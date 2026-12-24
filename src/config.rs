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
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub bind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_base: Option<String>,
    pub storage: StorageConfig,
    pub cdn: CdnConfig,
    pub publish: PublishConfig,
    pub logging: LoggingConfig,
    pub metrics: MetricsConfig,
    #[serde(skip_serializing_if = "GithubOidcConfig::is_default")]
    pub github_oidc: GithubOidcConfig,
    pub forks: BTreeMap<String, ForkConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:8080".into(),
            base_url: None,
            path_base: None,
            storage: StorageConfig::default(),
            cdn: CdnConfig::default(),
            publish: PublishConfig::default(),
            logging: LoggingConfig::default(),
            metrics: MetricsConfig::default(),
            github_oidc: GithubOidcConfig::default(),
            forks: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct StorageConfig {
    pub database: PathBuf,
    pub blobs: PathBuf,
    pub builds: PathBuf,
    pub packs: PathBuf,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            database: "data/styx.db".into(),
            blobs: "data/blobs".into(),
            builds: "data/builds".into(),
            packs: "data/packs".into(),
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
#[serde(deny_unknown_fields, default)]
pub struct ForkConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_token: Option<String>,
    pub client_zip_name: String,
    pub server_zip_name: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notify_watchdogs: Vec<NotifyWatchdog>,
    pub private: bool,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub private_users: HashMap<String, String>,
    pub prune_builds_days: u32,
    pub prune_keep_latest: u32,
    pub prune_content: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub builds_page_link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub builds_page_link_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_oidc: Option<ForkOidcConfig>,
}

impl Default for ForkConfig {
    fn default() -> Self {
        Self {
            update_token: None,
            client_zip_name: "SS14.Client".into(),
            server_zip_name: "SS14.Server_".into(),
            notify_watchdogs: Vec::new(),
            private: false,
            private_users: HashMap::new(),
            prune_builds_days: 90,
            prune_keep_latest: 1,
            prune_content: false,
            display_name: None,
            builds_page_link: None,
            builds_page_link_text: None,
            github_oidc: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ForkOidcConfig {
    pub repository_id: u64,
    pub repository_owner_id: u64,
    pub workflow: String,
    pub refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(default = "default_events")]
    pub events: Vec<String>,
    #[serde(default)]
    pub require_version_is_sha: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audience: Option<String>,
}

impl ForkOidcConfig {
    fn validate(&self, has_base_url: bool) -> anyhow::Result<()> {
        if self.repository_id == 0 || self.repository_owner_id == 0 {
            anyhow::bail!("repository_id and repository_owner_id must be set");
        }
        if self
            .workflow
            .strip_prefix(".github/workflows/")
            .is_none_or(str::is_empty)
        {
            anyhow::bail!("workflow must be a path like .github/workflows/publish.yml");
        }
        if self.refs.is_empty() {
            anyhow::bail!("refs must list at least one branch");
        }
        for r in &self.refs {
            if r.strip_prefix("refs/heads/").is_none_or(str::is_empty) {
                anyhow::bail!("refs must be branches like refs/heads/master, got {r:?}");
            }
        }
        if self.environment.as_ref().is_some_and(String::is_empty) {
            anyhow::bail!("environment must not be empty");
        }
        if self.events.is_empty() || self.events.iter().any(String::is_empty) {
            anyhow::bail!("events must not be empty");
        }
        match &self.audience {
            Some(a) if a.is_empty() => anyhow::bail!("audience must not be empty"),
            None if !has_base_url => anyhow::bail!("audience or base_url must be set"),
            _ => Ok(()),
        }
    }
}

// pull_request_target, workflow_run and issue_comment run on the branch too,
// but anyone can set them off, so they have to be allowed by name
fn default_events() -> Vec<String> {
    ["push", "workflow_dispatch", "schedule"]
        .map(String::from)
        .to_vec()
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, default)]
pub struct GithubOidcConfig {
    pub issuer: String,
    pub jwks_url: Url,
    pub leeway_secs: u64,
}

impl Default for GithubOidcConfig {
    fn default() -> Self {
        Self {
            issuer: "https://token.actions.githubusercontent.com".into(),
            jwks_url: Url::parse("https://token.actions.githubusercontent.com/.well-known/jwks")
                .unwrap(),
            leeway_secs: 60,
        }
    }
}

impl GithubOidcConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

// plain http only for local test servers
fn trusted_url(u: &Url) -> bool {
    match u.scheme() {
        "https" => true,
        "http" => match u.host() {
            Some(url::Host::Domain(d)) => d == "localhost",
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        },
        _ => false,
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
        if self.forks.values().any(|f| f.github_oidc.is_some()) {
            let g = &self.github_oidc;
            if !trusted_url(&g.jwks_url) {
                anyhow::bail!("github_oidc.jwks_url must be https");
            }
            if g.issuer.is_empty() {
                anyhow::bail!("github_oidc.issuer must not be empty");
            }
            if g.leeway_secs > 600 {
                anyhow::bail!("github_oidc.leeway_secs can't be over 600");
            }
        }
        for (name, fc) in &self.forks {
            if let Some(o) = &fc.github_oidc {
                o.validate(self.base_url.is_some())
                    .map_err(|e| anyhow::anyhow!("forks.{name}.github_oidc: {e}"))?;
            }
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
