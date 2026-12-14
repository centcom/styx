use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use bytes::Bytes;
use moka::sync::Cache;

pub type Hash = [u8; 32];

pub fn blake2b(data: &[u8]) -> Hash {
    let h = blake2b_simd::Params::new().hash_length(32).hash(data);
    h.as_bytes().try_into().unwrap()
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Compression {
    None = 0,
    Zstd = 1,
}

impl Compression {
    pub fn from_i64(v: i64) -> Self {
        if v == 1 { Self::Zstd } else { Self::None }
    }
}

pub type Variant = u16;

pub struct BlobStore {
    root: PathBuf,
    cache: Option<Cache<(Hash, Variant), Bytes>>,
    max_cached: usize,
    tmp: AtomicU64,
}

impl BlobStore {
    pub fn new(root: impl Into<PathBuf>, cache_bytes: u64) -> io::Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        let cache = (cache_bytes > 0).then(|| {
            Cache::builder()
                .max_capacity(cache_bytes)
                .weigher(|_, v: &Bytes| v.len().try_into().unwrap_or(u32::MAX))
                .build()
        });
        Ok(Self {
            root,
            cache,
            max_cached: (cache_bytes / 8).min(64 << 20) as usize,
            tmp: AtomicU64::new(0),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path(&self, hash: &Hash, variant: Variant) -> PathBuf {
        let hex = hex::encode(hash);
        let dir = self.root.join(&hex[0..2]).join(&hex[2..4]);
        match variant {
            0 => dir.join(hex),
            v => dir.join(format!("{hex}.v{v}")),
        }
    }

    pub fn exists(&self, hash: &Hash, variant: Variant) -> bool {
        self.path(hash, variant).is_file()
    }

    // no fsync here, call sync() once before committing to the db
    pub fn write(&self, hash: &Hash, variant: Variant, data: &[u8]) -> io::Result<()> {
        let path = self.path(hash, variant);
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let n = self.tmp.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(
            ".{}.{}.{n}.tmp",
            hex::encode(hash),
            std::process::id()
        ));
        if let Err(e) = fs::write(&tmp, data).and_then(|_| fs::rename(&tmp, &path)) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        if let Some(c) = &self.cache {
            c.invalidate(&(*hash, variant));
        }
        Ok(())
    }

    pub fn sync(&self) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            let dir = fs::File::open(&self.root)?;
            rustix::fs::syncfs(&dir)?;
        }
        Ok(())
    }

    pub fn cached(&self, hash: &Hash, variant: Variant) -> Option<Bytes> {
        self.cache.as_ref()?.get(&(*hash, variant))
    }

    pub fn read(&self, hash: &Hash, variant: Variant) -> io::Result<Bytes> {
        if let Some(b) = self.cached(hash, variant) {
            metrics::counter!("styx_blob_cache_hits_total").increment(1);
            return Ok(b);
        }
        let data = Bytes::from(fs::read(self.path(hash, variant))?);
        if let Some(c) = &self.cache {
            metrics::counter!("styx_blob_cache_misses_total").increment(1);
            if data.len() <= self.max_cached {
                c.insert((*hash, variant), data.clone());
            }
        }
        Ok(data)
    }

    pub fn remove(&self, hash: &Hash, variant: Variant) -> io::Result<()> {
        if let Some(c) = &self.cache {
            c.invalidate(&(*hash, variant));
        }
        match fs::remove_file(self.path(hash, variant)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    pub fn cache_size(&self) -> (u64, u64) {
        match &self.cache {
            Some(c) => {
                c.run_pending_tasks();
                (c.entry_count(), c.weighted_size())
            }
            None => (0, 0),
        }
    }

    pub fn temp_files(&self) -> Vec<PathBuf> {
        walkdir(&self.root)
            .into_iter()
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with('.') && n.ends_with(".tmp"))
            })
            .collect()
    }

    pub fn walk(&self) -> impl Iterator<Item = (Hash, Variant, PathBuf)> {
        walkdir(&self.root).into_iter().filter_map(|p| {
            let name = p.file_name()?.to_str()?;
            let (hex, variant) = match name.split_once(".v") {
                Some((h, v)) => (h, v.parse().ok()?),
                None => (name, 0),
            };
            let mut hash = [0u8; 32];
            hex::decode_to_slice(hex, &mut hash).ok()?;
            Some((hash, variant, p))
        })
    }
}

fn walkdir(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(t) if t.is_file() => out.push(e.path()),
                _ => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blake2b_matches_robust_cdn() {
        assert_eq!(
            hex::encode_upper(blake2b(b"test content")),
            "8D3BD9BFD005F4179699B9212273284C6DE851AE910EEE2FD1BB0D96EDE65A3D"
        );
    }
}
