use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use sqlx::SqlitePool;

use crate::{
    blob::{Compression, Hash},
    download::{EntryMeta, Pack},
};

pub struct VersionInfo {
    pub id: i64,
    pub count_distinct: i64,
    pub manifest_hash: Hash,
    pub manifest_zstd: Bytes,
    manifest_plain: OnceLock<Bytes>,
    pub entries: Arc<[EntryMeta]>,
    pub pack: Option<Arc<Pack>>,
}

impl VersionInfo {
    pub fn manifest_plain(&self) -> std::io::Result<Bytes> {
        if let Some(b) = self.manifest_plain.get() {
            return Ok(b.clone());
        }
        let data = Bytes::from(zstd::stream::decode_all(&self.manifest_zstd[..])?);
        Ok(self.manifest_plain.get_or_init(|| data).clone())
    }
}

#[derive(Debug, Clone, thiserror::Error)]
enum LoadError {
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Db(String),
}

pub struct VersionCache {
    cache: moka::future::Cache<(String, String), Arc<VersionInfo>>,
    packs_dir: std::path::PathBuf,
}

impl VersionCache {
    pub fn new(max_bytes: u64, packs_dir: std::path::PathBuf) -> Self {
        Self {
            packs_dir,
            cache: moka::future::Cache::builder()
                .max_capacity(max_bytes.max(1 << 20))
                .weigher(|_, v: &Arc<VersionInfo>| {
                    (v.manifest_zstd.len() * 4 + v.entries.len() * size_of::<EntryMeta>())
                        .try_into()
                        .unwrap_or(u32::MAX)
                })
                .build(),
        }
    }

    pub async fn get(
        &self,
        pool: &SqlitePool,
        fork: &str,
        version: &str,
    ) -> anyhow::Result<Option<Arc<VersionInfo>>> {
        let key = (fork.to_owned(), version.to_owned());
        match self
            .cache
            .try_get_with(key, load(pool, &self.packs_dir, fork, version))
            .await
        {
            Ok(v) => Ok(Some(v)),
            Err(e) => match &*e {
                LoadError::NotFound => Ok(None),
                LoadError::Db(m) => Err(anyhow::anyhow!("loading version: {m}")),
            },
        }
    }

    pub fn invalidate_all(&self) {
        self.cache.invalidate_all();
    }

    pub async fn invalidate(&self, fork: &str, version: &str) {
        self.cache
            .invalidate(&(fork.to_owned(), version.to_owned()))
            .await;
    }
}

async fn load(
    pool: &SqlitePool,
    packs_dir: &std::path::Path,
    fork: &str,
    version: &str,
) -> Result<Arc<VersionInfo>, LoadError> {
    let db = |e: sqlx::Error| LoadError::Db(e.to_string());
    let row: Option<(i64, i64, Vec<u8>, Vec<u8>)> = sqlx::query_as(
        "SELECT cv.id, cv.count_distinct_blobs, cv.manifest_hash, cv.manifest_data \
         FROM content_version cv JOIN fork f ON f.id = cv.fork_id \
         WHERE f.name = ? AND cv.version = ?",
    )
    .bind(fork)
    .bind(version)
    .fetch_optional(pool)
    .await
    .map_err(db)?;
    let (id, count_distinct, hash, data) = row.ok_or(LoadError::NotFound)?;

    let rows: Vec<(Vec<u8>, i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT c.hash, c.size, c.compression, c.stored_size, c.variant \
         FROM content_manifest_entry e JOIN content c ON c.id = e.content_id \
         WHERE e.version_id = ? ORDER BY e.manifest_idx",
    )
    .bind(id)
    .fetch_all(pool)
    .await
    .map_err(db)?;

    let entries = rows
        .into_iter()
        .map(|(h, size, c, stored, variant)| {
            Ok(EntryMeta {
                hash: h.try_into().map_err(|_| LoadError::Db("bad hash".into()))?,
                size: size as u32,
                compression: Compression::from_i64(c),
                stored_size: stored as u32,
                variant: variant as u16,
            })
        })
        .collect::<Result<Arc<[_]>, LoadError>>()?;

    let pack_row: Option<(String, Vec<u8>)> =
        sqlx::query_as("SELECT file, chunks FROM stream_pack WHERE version_id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(db)?;
    let pack = pack_row.and_then(|(file, idx)| {
        let chunks = Pack::decode_index(&idx)?;
        match std::fs::File::open(packs_dir.join(&file)) {
            Ok(file) => Some(Arc::new(Pack { file, chunks })),
            Err(e) => {
                tracing::warn!(file, error = %e, "stream pack missing");
                None
            }
        }
    });

    Ok(Arc::new(VersionInfo {
        pack,
        id,
        count_distinct,
        manifest_hash: hash
            .try_into()
            .map_err(|_| LoadError::Db("bad manifest hash".into()))?,
        manifest_zstd: Bytes::from(data),
        manifest_plain: OnceLock::new(),
        entries,
    }))
}
