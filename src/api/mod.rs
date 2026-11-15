use std::time::Instant;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, MatchedPath, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, options, post},
};
use serde_json::json;
use tower::Layer;
use tower_http::{
    compression::CompressionLayer, normalize_path::NormalizePathLayer, trace::TraceLayer,
};

use crate::state::AppState;

pub mod auth;
pub mod content;
pub mod error;
pub mod forks;
pub mod publish;

pub fn router(app: AppState) -> Router {
    let max_file = (app.cfg.publish.max_file_size_mb << 20) as usize;

    let compressed = Router::new()
        .route("/fork/{fork}", get(forks::build_page))
        .route("/fork/{fork}/manifest", get(forks::manifest))
        .layer(
            CompressionLayer::new()
                .gzip(true)
                .br(true)
                .no_deflate()
                .no_zstd(),
        );

    let routes = Router::new()
        .route("/control/status", get(status))
        .route("/health", get(|| async { "ok" }))
        .route(
            "/fork/{fork}/version/{version}/manifest",
            get(content::manifest),
        )
        .route(
            "/fork/{fork}/version/{version}/download",
            options(content::download_options)
                .post(content::download)
                .layer(DefaultBodyLimit::max(content::MAX_DOWNLOAD_REQUEST_SIZE)),
        )
        .route("/version/{version}/manifest", get(content::compat_manifest))
        .route(
            "/version/{version}/download",
            options(content::compat_download_options)
                .post(content::compat_download)
                .layer(DefaultBodyLimit::max(content::MAX_DOWNLOAD_REQUEST_SIZE)),
        )
        .route(
            "/fork/{fork}/version/{version}/file/{file}",
            get(forks::file),
        )
        .route("/fork/{fork}/control/update", post(publish::control_update))
        .route("/fork/{fork}/publish", post(publish::one_shot))
        .route("/fork/{fork}/publish/start", post(publish::start))
        .route(
            "/fork/{fork}/publish/file",
            post(publish::file).layer(DefaultBodyLimit::max(max_file)),
        )
        .route("/fork/{fork}/publish/finish", post(publish::finish))
        .merge(compressed);

    let routes = if app.cfg.metrics.enabled && app.cfg.metrics.bind.is_none() {
        routes.route("/metrics", get(crate::metrics::handler))
    } else {
        routes
    };

    let routes = routes.layer(middleware::from_fn(track));

    let pb = app.cfg.path_base().to_owned();
    let routes = if pb.is_empty() {
        routes
    } else {
        Router::new().nest(&pb, routes.clone()).merge(routes)
    };

    routes.layer(TraceLayer::new_for_http()).with_state(app)
}

pub fn service(
    app: AppState,
) -> axum::routing::IntoMakeService<tower_http::normalize_path::NormalizePath<Router>> {
    let svc = NormalizePathLayer::trim_trailing_slash().layer(router(app));
    axum::ServiceExt::<Request>::into_make_service(svc)
}

async fn track(req: Request, next: Next) -> Response {
    let start = Instant::now();
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map(|p| p.as_str().to_owned())
        .unwrap_or_else(|| "unmatched".into());
    let method = req.method().as_str().to_owned();
    let resp = next.run(req).await;
    let labels = [
        ("route", route),
        ("method", method),
        ("status", resp.status().as_u16().to_string()),
    ];
    metrics::counter!("styx_http_requests_total", &labels).increment(1);
    metrics::histogram!("styx_http_request_duration_seconds", &labels[..2])
        .record(start.elapsed().as_secs_f64());
    resp
}

async fn status(State(app): State<AppState>) -> Response {
    let count: Result<i64, _> = sqlx::query_scalar("SELECT COUNT(id) FROM content_version")
        .fetch_one(&app.db)
        .await;
    match count {
        Ok(n) => Json(json!({
            "status": "OK",
            "version": env!("CARGO_PKG_VERSION"),
            "contentVersions": n,
        }))
        .into_response(),
        Err(e) => {
            tracing::error!(error = %e, "status check failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "status": "Internal Server Error" })),
            )
                .into_response()
        }
    }
}

pub fn check_metrics_token(app: &AppState, headers: &HeaderMap) -> bool {
    let Some(token) = &app.cfg.metrics.token else {
        return true;
    };
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|t| {
            use subtle::ConstantTimeEq;
            t.as_bytes().ct_eq(token.as_bytes()).into()
        })
}
