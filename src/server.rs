use std::{convert::Infallible, pin::pin, time::Duration};

use axum::{Router, extract::Request, response::Response, routing::get};
use hyper::{body::Incoming, server::conn::http1};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    server::graceful::GracefulShutdown,
    service::TowerToHyperService,
};
use tokio::net::TcpListener;
use tower::Service;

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

// kestrel's keep-alive timeout. hyper counts the idle time between requests
// against the header timeout too, so anything shorter would close
// connections a proxy set up for robust.cdn still means to reuse
pub const HEADER_TIMEOUT: Duration = Duration::from_secs(130);

// axum::serve gives hyper no timer, which leaves connections that never send
// a request open forever
pub async fn serve_http<S>(
    listener: TcpListener,
    svc: S,
    header_timeout: Duration,
    shutdown: impl Future<Output = ()>,
) where
    S: Service<Request<Incoming>, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    let graceful = GracefulShutdown::new();
    let mut shutdown = pin!(shutdown);
    loop {
        let stream = tokio::select! {
            r = listener.accept() => match r {
                Ok((stream, _)) => stream,
                Err(e) => {
                    // usually out of file descriptors; don't spin on it
                    tracing::warn!(error = %e, "accepting a connection failed");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
            },
            _ = &mut shutdown => break,
        };
        let conn = http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(header_timeout)
            .serve_connection(TokioIo::new(stream), TowerToHyperService::new(svc.clone()));
        let conn = graceful.watch(conn);
        tokio::spawn(async move {
            let _ = conn.await;
        });
    }
    drop(listener);
    graceful.shutdown().await;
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
            serve_http(l, r, HEADER_TIMEOUT, async move { token.cancelled().await }).await;
        });
    }

    let _ = sd_notify::notify(false, &[sd_notify::NotifyState::Ready]);

    let token = app.shutdown.clone();
    serve_http(
        listener,
        api::service(app.clone()),
        HEADER_TIMEOUT,
        async move {
            shutdown_signal().await;
            tracing::info!("shutting down");
            let _ = sd_notify::notify(false, &[sd_notify::NotifyState::Stopping]);
            token.cancel();
        },
    )
    .await;

    app.db.close().await;
    if let Some(l) = loki {
        l.shutdown().await;
    }
    Ok(())
}
