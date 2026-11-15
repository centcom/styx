use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

use figment::{
    Figment,
    providers::{Env, Format, Toml},
};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::names::is_valid_name;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_bind")]
    pub bind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_base: Option<String>,
    #[serde(default)]
    pub storage: StorageConfig,
    #[serde(default)]
    pub cdn: CdnConfig,
    #[serde(default)]
    pub publish: PublishConfig,
    #[serde(default)]
    pub logging: LoggingConfig,
    #[serde(default)]
    pub metrics: MetricsConfig,
    #[serde(default)]
    pub forks: BTreeMap<String, ForkConfig>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StorageConfig {
    #[serde(default = "default_database")]
    pub database: PathBuf,
    #[serde(default = "default_blobs")]
    pub blobs: PathBuf,
    #[serde(default = "default_builds")]
    pub builds: PathBuf,
    #[serde(default = "default_packs")]
    pub packs: PathBuf,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            database: default_database(),
            blobs: default_blobs(),
            builds: default_builds(),
            packs: default_packs(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct CdnConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_fork: Option<String>,
    pub stream_compress: bool,
    pub stream_compress_level: i32,
    pub blob_compress: bool,
    pub blob_compress_level: i32,
    pub blob_compress_savings_threshold: usize,
    pub send_pre_compressed: bool,
    pub manifest_compress_level: i32,
    pub auto_stream_compress_ratio: f32,
    pub log_requests: bool,
    pub blob_cache_mb: u64,
    pub version_cache_mb: u64,
    pub ingest_threads: usize,
    pub fast_ingest: bool,
    pub fast_ingest_level: i32,
    pub stream_packs: bool,
    pub stream_pack_level: i32,
    pub stream_pack_chunk_kb: usize,
    pub stream_pack_versions: usize,
    pub background_threads: usize,
}

impl Default for CdnConfig {
    fn default() -> Self {
        Self {
            default_fork: None,
            stream_compress: false,
            stream_compress_level: 5,
            blob_compress: true,
            blob_compress_level: 18,
            blob_compress_savings_threshold: 10,
            send_pre_compressed: true,
            manifest_compress_level: 18,
            auto_stream_compress_ratio: 0.5,
            log_requests: false,
            blob_cache_mb: 512,
            version_cache_mb: 64,
            ingest_threads: 0,
            fast_ingest: true,
            fast_ingest_level: 3,
            stream_packs: true,
            stream_pack_level: 19,
            stream_pack_chunk_kb: 1024,
            stream_pack_versions: 2,
            background_threads: 0,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct PublishConfig {
    pub in_progress_timeout_minutes: u64,
    pub max_file_size_mb: u64,
}

impl Default for PublishConfig {
    fn default() -> Self {
        Self {
            in_progress_timeout_minutes: 60,
            max_file_size_mb: 2048,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ForkConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_token: Option<String>,
    #[serde(default = "default_client_zip")]
    pub client_zip_name: String,
    #[serde(default = "default_server_zip")]
    pub server_zip_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notify_watchdogs: Vec<NotifyWatchdog>,
    #[serde(default)]
    pub private: bool,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub private_users: HashMap<String, String>,
    #[serde(default = "default_prune_days")]
    pub prune_builds_days: u32,
    #[serde(default = "default_keep_latest")]
    pub prune_keep_latest: u32,
    #[serde(default)]
    pub prune_content: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builds_page_link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builds_page_link_text: Option<String>,
}

impl Default for ForkConfig {
    fn default() -> Self {
        Self {
            update_token: None,
            client_zip_name: default_client_zip(),
            server_zip_name: default_server_zip(),
            notify_watchdogs: Vec::new(),
            private: false,
            private_users: HashMap::new(),
            prune_builds_days: default_prune_days(),
            prune_keep_latest: default_keep_latest(),
            prune_content: false,
            display_name: None,
            builds_page_link: None,
            builds_page_link_text: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NotifyWatchdog {
    pub watchdog_url: String,
    pub instance: String,
    pub api_token: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct LoggingConfig {
    pub level: String,
    pub overrides: HashMap<String, String>,
    pub console: ConsoleLoggingConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loki: Option<LokiLoggingConfig>,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: "info".into(),
            overrides: HashMap::new(),
            console: ConsoleLoggingConfig::default(),
            loki: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    #[default]
    Full,
    Compact,
    Pretty,
    Json,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct ConsoleLoggingConfig {
    pub enabled: bool,
    pub ansi: bool,
    pub format: LogFormat,
}

impl Default for ConsoleLoggingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            ansi: true,
            format: LogFormat::Full,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LokiLoggingConfig {
    #[serde(default = "yes")]
    pub enabled: bool,
    pub endpoint: Url,
    #[serde(default)]
    pub labels: HashMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct MetricsConfig {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

impl Default for MetricsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bind: None,
            token: None,
        }
    }
}

fn yes() -> bool {
    true
}
fn default_bind() -> String {
    "0.0.0.0:8080".into()
}
fn default_database() -> PathBuf {
    "data/styx.db".into()
}
fn default_blobs() -> PathBuf {
    "data/blobs".into()
}
fn default_builds() -> PathBuf {
    "data/builds".into()
}
fn default_packs() -> PathBuf {
    "data/packs".into()
}
fn default_client_zip() -> String {
    "SS14.Client".into()
}
fn default_server_zip() -> String {
    "SS14.Server_".into()
}
fn default_prune_days() -> u32 {
    90
}
fn default_keep_latest() -> u32 {
    1
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let mut fig = Figment::new();
        if path.exists() {
            fig = fig.merge(Toml::file(path));
        } else {
            eprintln!("config {} not found, using env only", path.display());
        }
        let cfg: Config = fig
            .merge(Env::prefixed("STYX_").split("__").ignore(&["config"]))
            .extract()?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if self.forks.is_empty() {
            anyhow::bail!("no forks configured");
        }
        for name in self.forks.keys() {
            if !is_valid_name(name) {
                anyhow::bail!("invalid fork name {name:?}");
            }
        }
        if self.base_url.as_ref().is_some_and(|u| !u.ends_with('/')) {
            anyhow::bail!("base_url must end with '/'");
        }
        if self
            .path_base
            .as_ref()
            .is_some_and(|pb| !pb.starts_with('/') || pb.ends_with('/'))
        {
            anyhow::bail!("path_base must start with '/' and not end with '/'");
        }
        Ok(())
    }

    pub fn path_base(&self) -> &str {
        self.path_base.as_deref().unwrap_or("")
    }

    pub fn fork(&self, name: &str) -> Option<&ForkConfig> {
        self.forks.get(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_config_parses() {
        let cfg: Config = toml::from_str(include_str!("../styx.example.toml")).unwrap();
        cfg.validate().unwrap();
    }
}
