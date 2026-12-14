use axum::{Router, routing::get};
use tokio::net::TcpListener;

use crate::{api, config::Config, jobs, logging, manifest, state::App};

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("sigterm handler");
        tokio::select! {
            _ = ctrl_c => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = ctrl_c.await;
}

pub async fn serve(cfg: Config) -> anyhow::Result<()> {
    let loki = logging::setup(&cfg.logging)?;
    if cfg.metrics.enabled {
        crate::metrics::install()?;
    }
    if cfg.base_url.is_none() {
        tracing::warn!("base_url is not set, publishing will fail");
    }

    let app = App::new(cfg).await?;
    manifest::rebuild_all(&app).await?;
    match crate::background::sweep_stale_blobs(&app).await {
        Ok(0) => {}
        Ok(n) => tracing::info!(files = n, "removed stale blob files"),
        Err(e) => tracing::warn!(error = ?e, "sweeping stale blob files failed"),
    }
    jobs::spawn(app.clone());
    crate::background::spawn(app.clone());

    let listener = TcpListener::bind(&app.cfg.bind).await?;
    tracing::info!(
        bind = app.cfg.bind,
        path_base = app.cfg.path_base(),
        forks = app.cfg.forks.len(),
        version = env!("CARGO_PKG_VERSION"),
        "styx listening"
    );

    if app.cfg.metrics.enabled
        && let Some(bind) = app.cfg.metrics.bind.clone()
    {
        let l = TcpListener::bind(&bind).await?;
        tracing::info!(bind, "metrics listening");
        let r = Router::new()
            .route("/metrics", get(crate::metrics::handler))
            .with_state(app.clone());
        let token = app.shutdown.clone();
        tokio::spawn(async move {
            let _ = axum::serve(l, r)
                .with_graceful_shutdown(async move { token.cancelled().await })
                .await;
        });
    }

    let _ = sd_notify::notify(false, &[sd_notify::NotifyState::Ready]);

    let token = app.shutdown.clone();
    axum::serve(listener, api::service(app.clone()))
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            tracing::info!("shutting down");
            let _ = sd_notify::notify(false, &[sd_notify::NotifyState::Stopping]);
            token.cancel();
        })
        .await?;

    app.db.close().await;
    if let Some(l) = loki {
        l.shutdown().await;
    }
    Ok(())
}
