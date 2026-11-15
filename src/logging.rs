use std::{collections::HashMap, str::FromStr};

use tracing::level_filters::LevelFilter;
use tracing_loki::BackgroundTaskController;
use tracing_subscriber::{
    Layer, filter::Targets, layer::SubscriberExt, registry::Registry, util::SubscriberInitExt,
};

use crate::config::{LogFormat, LoggingConfig};

type BoxLayer = Box<dyn Layer<Registry> + Send + Sync + 'static>;

pub struct LokiGuard {
    controller: BackgroundTaskController,
    task: tokio::task::JoinHandle<()>,
}

impl LokiGuard {
    pub async fn shutdown(self) {
        self.controller.shutdown().await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), self.task).await;
    }
}

fn filter(default: LevelFilter, overrides: &HashMap<String, String>) -> Targets {
    let mut t = Targets::new()
        .with_default(default)
        .with_target("sqlx", LevelFilter::WARN);
    for (target, level) in overrides {
        match LevelFilter::from_str(level) {
            Ok(l) => t = t.with_target(target.as_str(), l),
            Err(_) => eprintln!("logging: invalid level {level:?} for {target:?}"),
        }
    }
    t
}

pub fn setup(c: &LoggingConfig) -> anyhow::Result<Option<LokiGuard>> {
    let level = LevelFilter::from_str(&c.level).unwrap_or(LevelFilter::INFO);
    let mut layers: Vec<BoxLayer> = Vec::new();

    if c.console.enabled {
        let f = filter(level, &c.overrides);
        let base = tracing_subscriber::fmt::layer().with_ansi(c.console.ansi);
        let layer = match c.console.format {
            LogFormat::Full => base.with_filter(f).boxed(),
            LogFormat::Compact => base.compact().with_filter(f).boxed(),
            LogFormat::Pretty => base.pretty().with_filter(f).boxed(),
            LogFormat::Json => base.json().flatten_event(true).with_filter(f).boxed(),
        };
        layers.push(layer);
    }

    let mut guard = None;
    if let Some(loki) = c.loki.as_ref().filter(|l| l.enabled) {
        let mut builder = tracing_loki::builder();
        for (k, v) in &loki.labels {
            builder = builder.label(k, v)?;
        }
        let (layer, controller, task) = builder.build_controller_url(loki.endpoint.clone())?;
        let task = tokio::spawn(task);
        let f = ["hyper", "hyper_util", "reqwest", "h2", "tracing_loki"]
            .into_iter()
            .fold(filter(level, &c.overrides), |t, n| {
                t.with_target(n, LevelFilter::OFF)
            });
        layers.push(layer.with_filter(f).boxed());
        guard = Some(LokiGuard { controller, task });
    }

    tracing_subscriber::registry().with(layers).init();
    Ok(guard)
}

pub fn setup_cli() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sqlx=warn".into()),
        )
        .compact()
        .try_init();
}
