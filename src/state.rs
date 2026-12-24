use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, RwLock},
    time::Duration,
};

use bytes::Bytes;
use sqlx::SqlitePool;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::{
    blob::BlobStore,
    config::Config,
    ingest::{IngestOptions, PrehashCache},
    versions::VersionCache,
};

pub type AppState = Arc<App>;

pub struct ForkManifest {
    pub json: Bytes,
    pub etag: String,
}

pub struct App {
    pub cfg: Arc<Config>,
    pub db: SqlitePool,
    pub blobs: Arc<BlobStore>,
    pub versions: VersionCache,
    pub manifests: RwLock<HashMap<String, Arc<ForkManifest>>>,
    pub manifest_rebuild: tokio::sync::Mutex<()>,
    pub prehash: PrehashCache,
    pub http: reqwest::Client,
    pub pool: Arc<rayon::ThreadPool>,
    pub ingest_triggers: HashMap<String, Arc<Notify>>,
    pub gc_lock: tokio::sync::RwLock<()>,
    pub bg_pool: Arc<rayon::ThreadPool>,
    pub bg_trigger: Notify,
    pub retired:
        std::sync::Mutex<Vec<(crate::blob::Hash, crate::blob::Variant, std::time::Instant)>>,
    pub shutdown: CancellationToken,
    pub jwks: crate::oidc::JwksCache,
    publishing: std::sync::Mutex<HashSet<(String, String)>>,
}

pub struct PublishGuard {
    app: AppState,
    key: (String, String),
}

impl Drop for PublishGuard {
    fn drop(&mut self) {
        self.app.publishing.lock().unwrap().remove(&self.key);
    }
}

impl App {
    pub async fn new(cfg: Config) -> anyhow::Result<AppState> {
        let db = crate::db::connect(&cfg.storage.database).await?;
        crate::db::ensure_forks(&db, cfg.forks.keys()).await?;
        Self::with_db(cfg, db)
    }

    pub fn with_db(cfg: Config, db: SqlitePool) -> anyhow::Result<AppState> {
        std::fs::create_dir_all(&cfg.storage.builds)?;
        let blobs = Arc::new(BlobStore::new(
            &cfg.storage.blobs,
            cfg.cdn.blob_cache_mb << 20,
        )?);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(cfg.cdn.ingest_threads)
            .thread_name(|i| format!("styx-ingest-{i}"))
            .build()?;
        let bg_threads = match cfg.cdn.background_threads {
            0 => std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).max(1)),
            n => n,
        };
        let bg_pool = rayon::ThreadPoolBuilder::new()
            .num_threads(bg_threads)
            .thread_name(|i| format!("styx-bg-{i}"))
            .build()?;
        std::fs::create_dir_all(&cfg.storage.packs)?;
        let http = reqwest::Client::builder()
            .user_agent(concat!("Robust.Cdn styx/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(120))
            .build()?;
        Ok(Arc::new(App {
            versions: VersionCache::new(cfg.cdn.version_cache_mb << 20, cfg.storage.packs.clone()),
            ingest_triggers: cfg
                .forks
                .keys()
                .map(|k| (k.clone(), Arc::new(Notify::new())))
                .collect(),
            cfg: Arc::new(cfg),
            db,
            blobs,
            manifests: RwLock::default(),
            manifest_rebuild: Default::default(),
            prehash: PrehashCache::default(),
            http,
            pool: Arc::new(pool),
            gc_lock: Default::default(),
            bg_pool: Arc::new(bg_pool),
            bg_trigger: Notify::new(),
            retired: Default::default(),
            shutdown: CancellationToken::new(),
            jwks: Default::default(),
            publishing: Default::default(),
        }))
    }

    pub fn ingest_options(&self) -> IngestOptions {
        let c = &self.cfg.cdn;
        let level = if c.fast_ingest && c.fast_ingest_level < c.blob_compress_level {
            c.fast_ingest_level
        } else {
            c.blob_compress_level
        };
        IngestOptions {
            blob_compress: c.blob_compress,
            blob_compress_level: level,
            savings_threshold: c.blob_compress_savings_threshold,
            manifest_compress_level: c.manifest_compress_level,
        }
    }

    pub fn trigger_ingest(&self, fork: &str) {
        if let Some(n) = self.ingest_triggers.get(fork) {
            n.notify_one();
        }
    }

    pub fn base_url(&self, path: &str) -> String {
        format!("{}{path}", self.cfg.base_url.as_deref().unwrap_or(""))
    }

    pub fn fork_dir(&self, fork: &str) -> std::path::PathBuf {
        self.cfg.storage.builds.join(fork)
    }

    pub fn version_dir(&self, fork: &str, version: &str) -> std::path::PathBuf {
        self.fork_dir(fork).join(version)
    }

    pub fn fork_manifest(&self, fork: &str) -> Option<Arc<ForkManifest>> {
        self.manifests.read().unwrap().get(fork).cloned()
    }

    pub fn lock_publish(self: &Arc<Self>, fork: &str, version: &str) -> Option<PublishGuard> {
        let key = (fork.to_owned(), version.to_owned());
        self.publishing
            .lock()
            .unwrap()
            .insert(key.clone())
            .then(|| PublishGuard {
                app: self.clone(),
                key,
            })
    }

    pub fn publishing(&self, fork: &str) -> Vec<String> {
        self.publishing
            .lock()
            .unwrap()
            .iter()
            .filter(|(f, _)| f == fork)
            .map(|(_, v)| v.clone())
            .collect()
    }
}
