use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures::StreamExt;

use super::error::{ApiResult, AppError};
use crate::{
    download::{self, Mode},
    state::AppState,
    versions::VersionInfo,
};

pub const MAX_DOWNLOAD_REQUEST_SIZE: usize = 4 * 100_000;

fn accepts_zstd(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.contains("zstd"))
}

async fn load_version(app: &AppState, fork: &str, version: &str) -> ApiResult<Arc<VersionInfo>> {
    if app.cfg.fork(fork).is_none() {
        return Err(AppError::not_found(""));
    }
    app.versions
        .get(&app.db, fork, version)
        .await?
        .ok_or_else(|| AppError::not_found(""))
}

fn default_fork(app: &AppState) -> ApiResult<String> {
    app.cfg
        .cdn
        .default_fork
        .clone()
        .ok_or_else(|| AppError::not_found(""))
}

pub async fn manifest(
    State(app): State<AppState>,
    Path((fork, version)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult {
    let info = load_version(&app, &fork, &version).await?;
    metrics::counter!("styx_manifest_requests_total", "fork" => fork).increment(1);

    let mut resp = if accepts_zstd(&headers) {
        let mut r = Body::from(info.manifest_zstd.clone()).into_response();
        r.headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("zstd"));
        r
    } else {
        Body::from(info.manifest_plain()?).into_response()
    };
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    h.insert(
        "x-manifest-hash",
        HeaderValue::try_from(hex::encode_upper(info.manifest_hash))?,
    );
    Ok(resp)
}

pub async fn download_options() -> Response {
    (
        StatusCode::NO_CONTENT,
        [
            ("x-robust-download-min-protocol", "1"),
            ("x-robust-download-max-protocol", "1"),
        ],
    )
        .into_response()
}

pub async fn download(
    State(app): State<AppState>,
    Path((fork, version)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult {
    if headers
        .get(header::CONTENT_TYPE)
        .is_none_or(|v| v != "application/octet-stream")
    {
        return Err(AppError::bad_request(
            "Must specify application/octet-stream Content-Type",
        ));
    }
    if headers
        .get("x-robust-download-protocol")
        .is_none_or(|v| v != "1")
    {
        return Err(AppError::bad_request("Unknown X-Robust-Download-Protocol"));
    }

    let info = load_version(&app, &fork, &version).await?;

    if !body.len().is_multiple_of(4) {
        return Err(AppError::bad_request("Invalid request body"));
    }
    let n = info.entries.len();
    let mut seen = vec![false; n];
    let mut requested = Vec::with_capacity(body.len() / 4);
    let mut total_size = 0u64;
    for chunk in body.as_chunks::<4>().0 {
        let idx = i32::from_le_bytes(*chunk);
        let Some(i) = usize::try_from(idx).ok().filter(|&i| i < n) else {
            return Err(AppError::bad_request("Out of bounds manifest index"));
        };
        if std::mem::replace(&mut seen[i], true) {
            return Err(AppError::bad_request("Cannot request file twice"));
        }
        total_size += info.entries[i].size as u64;
        requested.push(i as u32);
    }

    let cdn = &app.cfg.cdn;
    let (mut stream, mut pre) = (cdn.stream_compress, cdn.send_pre_compressed);
    if cdn.auto_stream_compress_ratio > 0.0 {
        let ratio = requested.len() as f32 / info.count_distinct as f32;
        stream = ratio > cdn.auto_stream_compress_ratio;
        pre = !stream;
    }
    let zstd = accepts_zstd(&headers);
    let mode = if stream && zstd {
        Mode::Stream(cdn.stream_compress_level)
    } else if pre {
        Mode::PreCompressed
    } else {
        Mode::Plain
    };

    let content_length = download::content_length(mode, &info.entries, &requested);
    let files = requested.len();
    let req_hash = cdn.log_requests.then(|| crate::blob::blake2b(&body));
    let sent = Arc::new(AtomicU64::new(0));
    let s2 = sent.clone();
    let labels = [("fork", fork.clone()), ("mode", mode.label().to_owned())];
    metrics::counter!("styx_download_requests_total", &labels).increment(1);
    metrics::counter!("styx_download_files_total", &labels).increment(files as u64);
    metrics::counter!("styx_download_uncompressed_bytes_total", &labels).increment(total_size);
    let bytes_counter = metrics::counter!("styx_download_bytes_sent_total", &labels);
    let version_id = info.id;
    let started = std::time::Instant::now();

    let inner = download::stream(
        app.blobs.clone(),
        info.entries.clone(),
        requested.into(),
        mode,
        info.pack.clone(),
    );
    let body_stream = async_stream::stream! {
        futures::pin_mut!(inner);
        while let Some(item) = inner.next().await {
            match &item {
                Ok(b) => {
                    s2.fetch_add(b.len() as u64, Ordering::Relaxed);
                    bytes_counter.increment(b.len() as u64);
                }
                Err(e) => {
                    tracing::error!(error = %e, version_id, "download stream failed");
                    metrics::counter!("styx_download_errors_total").increment(1);
                }
            }
            let stop = item.is_err();
            yield item;
            if stop {
                return;
            }
        }
        let bytes = s2.load(Ordering::Relaxed);
        if let Some(h) = req_hash {
            tracing::info!(
                target: "styx::request_log",
                version_id,
                compression = mode.label(),
                protocol = 1,
                bytes_sent = bytes,
                files,
                hash = hex::encode_upper(h),
                "RequestLog"
            );
        }
        tracing::debug!(files, bytes, ms = started.elapsed().as_millis() as u64, "download finished");
    };
    drop(sent);

    let mut resp = Response::new(Body::from_stream(body_stream));
    let h = resp.headers_mut();
    if total_size > 0 {
        h.insert(
            "x-robust-download-total-size",
            HeaderValue::from(total_size),
        );
    }
    if let Some(len) = content_length {
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    }
    if matches!(mode, Mode::Stream(_)) {
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("zstd"));
    }
    Ok(resp)
}

pub async fn compat_manifest(
    state: State<AppState>,
    Path(version): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let fork = default_fork(&state)?;
    manifest(state, Path((fork, version)), headers).await
}

pub async fn compat_download_options(State(app): State<AppState>) -> ApiResult {
    default_fork(&app)?;
    Ok(download_options().await)
}

pub async fn compat_download(
    state: State<AppState>,
    Path(version): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult {
    let fork = default_fork(&state)?;
    download(state, Path((fork, version)), headers, body).await
}
