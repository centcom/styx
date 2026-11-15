use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::SystemTime,
};

use anyhow::Context;
use rayon::prelude::*;
use sqlx::{QueryBuilder, Sqlite, SqlitePool};
use zip::ZipArchive;

use crate::{
    blob::{BlobStore, Compression, Hash, Variant, blake2b},
    names::ordinal_cmp,
};

pub const MANIFEST_HEADER: &str = "Robust Content Manifest 1\n";

#[derive(Clone)]
pub struct SharedFile {
    file: Arc<File>,
    pos: u64,
    len: u64,
}

impl SharedFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Self {
            file: Arc::new(file),
            pos: 0,
            len,
        })
    }
}

impl Read for SharedFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read_at(buf, self.pos)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for SharedFile {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let new = match pos {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        self.pos = new.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bad seek"))?;
        Ok(self.pos)
    }
}

pub type Zip = ZipArchive<SharedFile>;

pub fn open_zip(path: &Path) -> anyhow::Result<Zip> {
    let f = SharedFile::open(path).with_context(|| format!("open {}", path.display()))?;
    ZipArchive::new(f).with_context(|| format!("read zip {}", path.display()))
}

#[derive(Debug, Clone)]
pub struct ZipEntry {
    pub index: usize,
    pub name: String,
    pub size: u64,
}

pub fn list_files(zip: &mut Zip) -> anyhow::Result<Vec<ZipEntry>> {
    let mut out = Vec::with_capacity(zip.len());
    for index in 0..zip.len() {
        let f = zip.by_index_raw(index)?;
        let name = f.name()?.into_owned();
        if name.ends_with('/') {
            continue;
        }
        out.push(ZipEntry {
            index,
            name,
            size: f.size(),
        });
    }
    out.sort_by(|a, b| ordinal_cmp(&a.name, &b.name));
    Ok(out)
}

fn read_entry(zip: &mut Zip, e: &ZipEntry, buf: &mut Vec<u8>) -> anyhow::Result<()> {
    buf.clear();
    buf.reserve(e.size as usize);
    zip.by_index(e.index)?.read_to_end(buf)?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct HashedEntry {
    pub entry: ZipEntry,
    pub hash: Hash,
}

pub struct HashedZip {
    pub entries: Vec<HashedEntry>,
    pub manifest: Vec<u8>,
    pub manifest_hash: Hash,
}

pub fn manifest_text<'a>(entries: impl Iterator<Item = (&'a str, &'a Hash)>) -> Vec<u8> {
    let mut m = Vec::with_capacity(1 << 20);
    m.extend_from_slice(MANIFEST_HEADER.as_bytes());
    let mut hex = [0u8; 64];
    for (name, hash) in entries {
        hex::encode_to_slice(hash, &mut hex).unwrap();
        hex.make_ascii_uppercase();
        m.extend_from_slice(&hex);
        m.push(b' ');
        m.extend_from_slice(name.as_bytes());
        m.push(b'\n');
    }
    m
}

pub fn hash_zip(path: &Path) -> anyhow::Result<HashedZip> {
    let mut zip = open_zip(path)?;
    let files = list_files(&mut zip)?;
    let entries = files
        .into_par_iter()
        .map_init(
            || (zip.clone(), Vec::new()),
            |(zip, buf), entry| {
                read_entry(zip, &entry, buf)?;
                Ok(HashedEntry {
                    hash: blake2b(buf),
                    entry,
                })
            },
        )
        .collect::<anyhow::Result<Vec<_>>>()?;
    let manifest = manifest_text(entries.iter().map(|e| (e.entry.name.as_str(), &e.hash)));
    let manifest_hash = blake2b(&manifest);
    Ok(HashedZip {
        entries,
        manifest,
        manifest_hash,
    })
}

#[derive(Default)]
pub struct PrehashCache {
    inner: Mutex<HashMap<PathBuf, (u64, SystemTime, Arc<HashedZip>)>>,
}

impl PrehashCache {
    fn key(path: &Path) -> Option<(PathBuf, u64, SystemTime)> {
        let meta = std::fs::metadata(path).ok()?;
        Some((path.canonicalize().ok()?, meta.len(), meta.modified().ok()?))
    }

    pub fn put(&self, path: &Path, hz: Arc<HashedZip>) {
        let Some((k, len, mtime)) = Self::key(path) else {
            return;
        };
        let mut m = self.inner.lock().unwrap();
        if m.len() >= 16 {
            m.clear();
        }
        m.insert(k, (len, mtime, hz));
    }

    pub fn take(&self, path: &Path) -> Option<Arc<HashedZip>> {
        let (k, len, mtime) = Self::key(path)?;
        let (l, t, hz) = self.inner.lock().unwrap().remove(&k)?;
        (l == len && t == mtime).then_some(hz)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct IngestOptions {
    pub blob_compress: bool,
    pub blob_compress_level: i32,
    pub savings_threshold: usize,
    pub manifest_compress_level: i32,
}

#[derive(Debug, Clone)]
pub struct IngestedEntry {
    pub hash: Hash,
    pub size: u64,
    pub written: Option<(Compression, u64)>,
}

pub type Known = HashMap<Hash, Variant>;

pub struct Ingested {
    pub level: i32,
    pub entries: Vec<IngestedEntry>,
    pub manifest_hash: Hash,
    pub manifest_zstd: Vec<u8>,
    pub new_blobs: usize,
    pub new_bytes: u64,
    pub total_bytes: u64,
}

fn compress_blob(
    c: &mut Option<zstd::bulk::Compressor<'static>>,
    opts: &IngestOptions,
    data: &[u8],
) -> anyhow::Result<Option<Vec<u8>>> {
    if !opts.blob_compress {
        return Ok(None);
    }
    if c.is_none() {
        *c = Some(zstd::bulk::Compressor::new(opts.blob_compress_level)?);
    }
    let out = c.as_mut().unwrap().compress(data)?;
    Ok((out.len() + opts.savings_threshold < data.len()).then_some(out))
}

pub fn ingest_zip(
    store: &BlobStore,
    path: &Path,
    opts: IngestOptions,
    known: &Known,
    prehashed: Option<&HashedZip>,
    cancel: &AtomicBool,
) -> anyhow::Result<Ingested> {
    let mut zip = open_zip(path)?;
    let jobs: Vec<(ZipEntry, Option<Hash>)> = match prehashed {
        Some(hz) => hz
            .entries
            .iter()
            .map(|e| (e.entry.clone(), Some(e.hash)))
            .collect(),
        None => list_files(&mut zip)?
            .into_iter()
            .map(|e| (e, None))
            .collect(),
    };
    let claimed = Mutex::new(HashSet::<Hash>::new());
    let have = |h: &Hash| known.get(h).is_some_and(|v| store.exists(h, *v));

    let results: Vec<(String, IngestedEntry)> = jobs
        .into_par_iter()
        .map_init(
            || (zip.clone(), Vec::new(), None),
            |(zip, buf, comp), (entry, pre)| {
                if cancel.load(Ordering::Relaxed) {
                    anyhow::bail!("cancelled");
                }
                if let Some(h) = pre
                    && have(&h)
                {
                    return Ok((
                        entry.name,
                        IngestedEntry {
                            hash: h,
                            size: entry.size,
                            written: None,
                        },
                    ));
                }
                read_entry(zip, &entry, buf)?;
                let hash = blake2b(buf);
                let size = buf.len() as u64;
                let fresh = !have(&hash) && claimed.lock().unwrap().insert(hash);
                let written = if fresh {
                    let (data, compression) = match compress_blob(comp, &opts, buf)? {
                        Some(c) => (c, Compression::Zstd),
                        None => (std::mem::take(buf), Compression::None),
                    };
                    store.write(&hash, 0, &data)?;
                    Some((compression, data.len() as u64))
                } else {
                    None
                };
                Ok((
                    entry.name,
                    IngestedEntry {
                        hash,
                        size,
                        written,
                    },
                ))
            },
        )
        .collect::<anyhow::Result<_>>()?;

    let manifest = manifest_text(results.iter().map(|(n, e)| (n.as_str(), &e.hash)));
    let manifest_hash = blake2b(&manifest);
    if let Some(hz) = prehashed
        && hz.manifest_hash != manifest_hash
    {
        anyhow::bail!("manifest hash changed since publish");
    }
    let manifest_zstd = zstd::bulk::compress(&manifest, opts.manifest_compress_level)?;

    let mut new_blobs = 0;
    let mut new_bytes = 0;
    let mut total_bytes = 0;
    let entries = results
        .into_iter()
        .map(|(_, e)| {
            total_bytes += e.size;
            if let Some((_, s)) = e.written {
                new_blobs += 1;
                new_bytes += s;
            }
            e
        })
        .collect();
    store.sync()?;
    Ok(Ingested {
        level: if opts.blob_compress {
            opts.blob_compress_level
        } else {
            0
        },
        entries,
        manifest_hash,
        manifest_zstd,
        new_blobs,
        new_bytes,
        total_bytes,
    })
}

pub async fn known_hashes(pool: &SqlitePool) -> Result<Known, sqlx::Error> {
    let rows: Vec<(Vec<u8>, i64)> = sqlx::query_as("SELECT hash, variant FROM content")
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(h, v)| Some((h.try_into().ok()?, v as Variant)))
        .collect())
}

pub async fn store_version(
    pool: &SqlitePool,
    fork_id: i64,
    version: &str,
    ing: &Ingested,
) -> anyhow::Result<i64> {
    let mut tx = pool.begin().await?;

    let mut seen = HashSet::new();
    let written: Vec<_> = ing
        .entries
        .iter()
        .filter(|e| e.written.is_some() && seen.insert(e.hash))
        .collect();
    for chunk in written.chunks(500) {
        let mut q = QueryBuilder::<Sqlite>::new(
            "INSERT INTO content (hash, size, compression, stored_size, level, variant) ",
        );
        q.push_values(chunk, |mut b, e| {
            let (c, s) = e.written.unwrap();
            b.push_bind(&e.hash[..])
                .push_bind(e.size as i64)
                .push_bind(c as i64)
                .push_bind(s as i64)
                .push_bind(ing.level)
                .push_bind(0i64);
        });
        q.push(
            " ON CONFLICT (hash) DO UPDATE SET size = excluded.size, \
             compression = excluded.compression, stored_size = excluded.stored_size, \
             level = excluded.level, variant = 0",
        );
        q.build().execute(&mut *tx).await?;
    }

    let distinct: Vec<Hash> = ing
        .entries
        .iter()
        .map(|e| e.hash)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let mut ids = HashMap::with_capacity(distinct.len());
    for chunk in distinct.chunks(900) {
        let mut q = QueryBuilder::<Sqlite>::new("SELECT id, hash FROM content WHERE hash IN (");
        let mut sep = q.separated(", ");
        for h in chunk {
            sep.push_bind(&h[..]);
        }
        q.push(")");
        let rows: Vec<(i64, Vec<u8>)> = q.build_query_as().fetch_all(&mut *tx).await?;
        for (id, h) in rows {
            if let Ok(h) = Hash::try_from(h) {
                ids.insert(h, id);
            }
        }
    }
    if ids.len() != distinct.len() {
        anyhow::bail!("content rows vanished during ingest");
    }

    let version_id: i64 = sqlx::query_scalar(
        "INSERT INTO content_version (fork_id, version, time_added, manifest_hash, manifest_data, count_distinct_blobs) \
         VALUES (?, ?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(fork_id)
    .bind(version)
    .bind(crate::db::now_ms())
    .bind(&ing.manifest_hash[..])
    .bind(&ing.manifest_zstd)
    .bind(distinct.len() as i64)
    .fetch_one(&mut *tx)
    .await?;

    let rows: Vec<(i64, i64)> = ing
        .entries
        .iter()
        .enumerate()
        .map(|(i, e)| (i as i64, ids[&e.hash]))
        .collect();
    for chunk in rows.chunks(3000) {
        let mut q = QueryBuilder::<Sqlite>::new(
            "INSERT INTO content_manifest_entry (version_id, manifest_idx, content_id) ",
        );
        q.push_values(chunk, |mut b, (idx, cid)| {
            b.push_bind(version_id).push_bind(*idx).push_bind(*cid);
        });
        q.build().execute(&mut *tx).await?;
    }

    sqlx::query("UPDATE fork_version SET available = 1 WHERE fork_id = ? AND name = ?")
        .bind(fork_id)
        .bind(version)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(version_id)
}
