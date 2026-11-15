use std::{sync::OnceLock, time::Duration};

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use metrics_exporter_prometheus::{Matcher, PrometheusBuilder, PrometheusHandle};

use crate::state::AppState;

static HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();

pub fn install() -> anyhow::Result<()> {
    if HANDLE.get().is_some() {
        return Ok(());
    }
    let handle = PrometheusBuilder::new()
        .set_buckets_for_metric(
            Matcher::Full("styx_http_request_duration_seconds".into()),
            &[
                0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0,
                300.0,
            ],
        )?
        .set_buckets_for_metric(
            Matcher::Full("styx_ingest_duration_seconds".into()),
            &[1.0, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0],
        )?
        .install_recorder()?;
    metrics::gauge!("styx_build_info", "version" => env!("CARGO_PKG_VERSION")).set(1.0);
    let h = handle.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(10));
        loop {
            tick.tick().await;
            h.run_upkeep();
        }
    });
    let _ = HANDLE.set(handle);
    Ok(())
}

async fn collect(app: &AppState) {
    let (entries, bytes) = app.blobs.cache_size();
    metrics::gauge!("styx_blob_cache_entries").set(entries as f64);
    metrics::gauge!("styx_blob_cache_bytes").set(bytes as f64);

    let rows: Result<Vec<(String, i64)>, _> = sqlx::query_as(
        "SELECT f.name, COUNT(cv.id) FROM fork f LEFT JOIN content_version cv ON cv.fork_id = f.id GROUP BY f.id",
    )
    .fetch_all(&app.db)
    .await;
    for (fork, n) in rows.into_iter().flatten() {
        metrics::gauge!("styx_content_versions", "fork" => fork).set(n as f64);
    }
    if let Ok((n, stored, size)) = sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT COUNT(*), COALESCE(SUM(stored_size), 0), COALESCE(SUM(size), 0) FROM content",
    )
    .fetch_one(&app.db)
    .await
    {
        metrics::gauge!("styx_blobs").set(n as f64);
        metrics::gauge!("styx_blobs_stored_bytes").set(stored as f64);
        metrics::gauge!("styx_blobs_uncompressed_bytes").set(size as f64);
    }
}

pub async fn handler(State(app): State<AppState>, headers: HeaderMap) -> Response {
    if !crate::api::check_metrics_token(&app, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    collect(&app).await;
    let body = HANDLE.get().map(|h| h.render()).unwrap_or_default();
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], body).into_response()
}
