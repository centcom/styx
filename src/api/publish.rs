use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use futures::StreamExt;
use serde::Deserialize;
use tokio::io::AsyncWriteExt;

use super::{
    auth::{self, Publisher, Stage},
    error::{ApiResult, AppError},
};
use crate::{
    config::ForkConfig,
    names::is_valid_name,
    publish::{self, Kind, VersionMeta},
    state::{AppState, PublishGuard},
};

fn parse<T: for<'de> Deserialize<'de>>(body: &[u8]) -> ApiResult<T> {
    serde_json::from_slice(body).map_err(|e| AppError::bad_request(e.to_string()))
}

fn require_base_url(app: &AppState) -> ApiResult<()> {
    match &app.cfg.base_url {
        Some(u) if u.ends_with('/') => Ok(()),
        _ => Err(AppError::status(
            StatusCode::INTERNAL_SERVER_ERROR,
            "base_url is not set",
        )),
    }
}

async fn check_new_version(app: &AppState, fork: &str, version: &str) -> ApiResult<()> {
    if !is_valid_name(version) {
        return Err(AppError::bad_request("Invalid version name"));
    }
    if publish::version_exists(app, fork, version).await? {
        return Err(AppError::conflict("Version already exists"));
    }
    Ok(())
}

fn no_content() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

fn lock(app: &AppState, fork: &str, version: &str) -> ApiResult<PublishGuard> {
    app.lock_publish(fork, version)
        .ok_or_else(|| AppError::conflict("Version is already being published"))
}

fn log_published(fork: &str, version: &str, publisher: &Publisher) {
    let c = publisher.claims();
    tracing::info!(
        fork,
        version,
        run_id = c.map(|c| c.run_id.as_str()),
        run_attempt = c.map(|c| c.run_attempt.as_str()),
        actor = c.and_then(|c| c.actor.as_deref()),
        sha = c.and_then(|c| c.sha.as_deref()),
        event_name = c.map(|c| c.event_name.as_str()),
        "publish succeeded"
    );
}

fn published(app: &AppState, fork: &str, ready: bool) {
    if ready {
        let (app, fork) = (app.clone(), fork.to_owned());
        tokio::spawn(async move { crate::jobs::notify_watchdogs(&app, &fork).await });
    } else {
        app.trigger_ingest(fork);
    }
}

#[derive(Deserialize)]
struct OneShot {
    #[serde(flatten)]
    meta: VersionMeta,
    #[serde(default, alias = "Archive")]
    archive: String,
}

pub async fn one_shot(
    State(app): State<AppState>,
    Path(fork): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult {
    let (fc, publisher) = auth::publisher(&app, &fork, &headers, Stage::Fresh).await?;
    let fc = fc.clone();
    require_base_url(&app)?;
    let req: OneShot = parse(&body)?;
    if req.archive.trim().is_empty() {
        return Err(AppError::bad_request("Archive is empty"));
    }
    auth::check_version(&fork, &fc, &publisher, &req.meta.version)?;
    let guard = lock(&app, &fork, &req.meta.version)?;
    check_new_version(&app, &fork, &req.meta.version).await?;
    // a dropped request must not stop halfway and leave files behind
    tokio::spawn(one_shot_publish(app, fork, fc, req, guard, publisher)).await?
}

async fn one_shot_publish(
    app: AppState,
    fork: String,
    fc: ForkConfig,
    req: OneShot,
    guard: PublishGuard,
    publisher: Publisher,
) -> ApiResult {
    let version = req.meta.version.clone();
    tracing::info!(fork, version, "starting one-shot publish");
    metrics::counter!("styx_publish_total", "fork" => fork.clone(), "kind" => "oneshot")
        .increment(1);

    let tmp_dir = app.cfg.storage.builds.join(".tmp");
    tokio::fs::create_dir_all(&tmp_dir).await?;
    let tmp = tempfile::NamedTempFile::new_in(&tmp_dir)?;
    let mut out = tokio::fs::File::from_std(tmp.reopen()?);
    let resp = app
        .http
        .get(&req.archive)
        .send()
        .await
        .and_then(|r| r.error_for_status())?;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        out.write_all(&chunk?).await?;
    }
    out.flush().await?;
    drop(out);

    let dir = app.version_dir(&fork, &version);
    let (d, archive) = (dir.clone(), tmp.path().to_owned());
    let pool = app.pool.clone();
    let files = tokio::task::spawn_blocking(move || {
        pool.install(|| publish::extract_artifacts(&archive, &fc, &d))
    })
    .await?;
    drop(tmp);

    let files = match files {
        Ok(Some(f)) => f,
        Ok(None) => return Err(AppError::bad_request("Client zip is missing!")),
        Err(e) => {
            publish::remove_dir(dir).await?;
            return Err(e.into());
        }
    };
    let record = publisher.record();
    let ready = match publish::finalize(&app, &fork, &req.meta, files, false, &record).await {
        Ok(r) => r,
        Err(e) => {
            publish::remove_dir(dir).await?;
            return Err(e.into());
        }
    };
    drop(guard);
    published(&app, &fork, ready);
    log_published(&fork, &version, &publisher);
    Ok(no_content())
}

pub async fn start(
    State(app): State<AppState>,
    Path(fork): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult {
    let (fc, publisher) = auth::publisher(&app, &fork, &headers, Stage::Fresh).await?;
    require_base_url(&app)?;
    let meta: VersionMeta = parse(&body)?;
    auth::check_version(&fork, fc, &publisher, &meta.version)?;
    let _guard = lock(&app, &fork, &meta.version)?;
    check_new_version(&app, &fork, &meta.version).await?;

    tracing::info!(fork, version = meta.version, "starting multi publish");
    let fork_id = crate::db::fork_id(&app.db, &fork).await?;
    let existing: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM publish_in_progress WHERE fork_id = ? AND version = ?)",
    )
    .bind(fork_id)
    .bind(&meta.version)
    .fetch_one(&app.db)
    .await?;
    if existing {
        tracing::warn!(
            fork,
            version = meta.version,
            "restarting in-progress publish"
        );
        publish::abort(&app, &fork, &meta.version).await?;
    }

    let claims = publisher.claims();
    sqlx::query(
        "INSERT INTO publish_in_progress (fork_id, version, start_time, engine_version, source_url, \
         source_commit_id, source_branch_name, engine_source_url, engine_source_commit_id, engine_source_branch_name, \
         oidc_run_id, oidc_run_attempt, oidc_claims) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(fork_id)
    .bind(&meta.version)
    .bind(crate::db::now_ms())
    .bind(&meta.engine_version)
    .bind(&meta.source_url)
    .bind(&meta.source_commit_id)
    .bind(&meta.source_branch_name)
    .bind(&meta.engine_source_url)
    .bind(&meta.engine_source_commit_id)
    .bind(&meta.engine_source_branch_name)
    .bind(claims.map(|c| &c.run_id))
    .bind(claims.map(|c| &c.run_attempt))
    .bind(claims.map(|_| publisher.record()))
    .execute(&app.db)
    .await?;
    tokio::fs::create_dir_all(app.version_dir(&fork, &meta.version)).await?;
    metrics::counter!("styx_publish_total", "fork" => fork, "kind" => "multi").increment(1);
    Ok(no_content())
}

async fn in_progress_meta(
    app: &AppState,
    fork: &str,
    version: &str,
) -> ApiResult<(VersionMeta, Option<String>)> {
    let row: Option<(String, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>)> =
        sqlx::query_as(
            "SELECT p.version, p.engine_version, p.source_url, p.source_commit_id, p.source_branch_name, \
             p.engine_source_url, p.engine_source_commit_id, p.engine_source_branch_name, p.oidc_claims \
             FROM publish_in_progress p JOIN fork f ON f.id = p.fork_id WHERE f.name = ? AND p.version = ?",
        )
        .bind(fork)
        .bind(version)
        .fetch_optional(&app.db)
        .await?;
    let r = row.ok_or_else(|| AppError::not_found("Unknown in-progress version"))?;
    let meta = VersionMeta {
        version: r.0,
        engine_version: r.1.unwrap_or_default(),
        source_url: r.2,
        source_commit_id: r.3,
        source_branch_name: r.4,
        engine_source_url: r.5,
        engine_source_commit_id: r.6,
        engine_source_branch_name: r.7,
    };
    Ok((meta, r.8))
}

pub async fn file(
    State(app): State<AppState>,
    Path(fork): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult {
    let stage = headers
        .get("robust-cdn-publish-version")
        .and_then(|v| v.to_str().ok())
        .map_or(Stage::Fresh, Stage::InProgress);
    auth::publisher(&app, &fork, &headers, stage).await?;
    let header = |n: &str| {
        headers
            .get(n)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
            .ok_or_else(|| AppError::bad_request(format!("Missing {n} header")))
    };
    let file_name = header("robust-cdn-publish-file")?;
    let version = header("robust-cdn-publish-version")?;
    if !is_valid_name(&file_name) {
        return Err(AppError::bad_request("Invalid artifact file name"));
    }
    in_progress_meta(&app, &fork, &version).await?;

    let dir = app.version_dir(&fork, &version);
    let path = dir.join(&file_name);
    if tokio::fs::try_exists(&path).await? {
        return Err(AppError::conflict("File already published"));
    }
    tracing::debug!(fork, version, file_name, "receiving publish file");

    let part = dir.join(format!(".{file_name}.part"));
    let res: anyhow::Result<()> = async {
        let mut out =
            tokio::io::BufWriter::with_capacity(1 << 20, tokio::fs::File::create(&part).await?);
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            out.write_all(&chunk?).await?;
        }
        out.flush().await?;
        out.into_inner().sync_all().await?;
        tokio::fs::rename(&part, &path).await?;
        Ok(())
    }
    .await;
    if let Err(e) = res {
        let _ = tokio::fs::remove_file(&part).await;
        if let Some(err) = e.downcast_ref::<axum::Error>()
            && let Some(src) = std::error::Error::source(err)
            && src.is::<http_body_util::LengthLimitError>()
        {
            return Err(AppError::status(
                StatusCode::PAYLOAD_TOO_LARGE,
                "File too large",
            ));
        }
        return Err(e.into());
    }
    Ok(no_content())
}

#[derive(Deserialize)]
struct Finish {
    #[serde(alias = "Version")]
    version: String,
}

pub async fn finish(
    State(app): State<AppState>,
    Path(fork): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult {
    let req = serde_json::from_slice::<Finish>(&body).ok();
    let stage = req
        .as_ref()
        .map_or(Stage::Fresh, |r| Stage::InProgress(&r.version));
    let (fc, publisher) = auth::publisher(&app, &fork, &headers, stage).await?;
    let fc = fc.clone();
    let req: Finish = match req {
        Some(r) => r,
        None => parse(&body)?,
    };
    let guard = lock(&app, &fork, &req.version)?;
    let (meta, started_by) = in_progress_meta(&app, &fork, &req.version).await?;
    let record = started_by.unwrap_or_else(|| Publisher::Token.record());
    tokio::spawn(finish_publish(
        app, fork, fc, meta, guard, publisher, record,
    ))
    .await?
}

async fn finish_publish(
    app: AppState,
    fork: String,
    fc: ForkConfig,
    meta: VersionMeta,
    guard: PublishGuard,
    publisher: Publisher,
    record: String,
) -> ApiResult {
    tracing::info!(fork, version = meta.version, "finishing multi publish");
    let dir = app.version_dir(&fork, &meta.version);
    let mut files = Vec::new();
    let mut rd = tokio::fs::read_dir(&dir).await?;
    while let Some(e) = rd.next_entry().await? {
        if !e.file_type().await?.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(kind) = publish::classify(&fc, &name) {
            files.push((kind, e.path()));
        }
    }
    if !files.iter().any(|(k, _)| *k == Kind::Client) {
        publish::abort(&app, &fork, &meta.version).await?;
        return Err(AppError::status(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Publish failed: no client zip was provided",
        ));
    }
    let ready = publish::finalize(&app, &fork, &meta, files, true, &record).await?;
    drop(guard);
    published(&app, &fork, ready);
    log_published(&fork, &meta.version, &publisher);
    Ok(no_content())
}

pub async fn control_update(
    State(app): State<AppState>,
    Path(fork): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    auth::publisher(&app, &fork, &headers, Stage::Fresh).await?;
    app.trigger_ingest(&fork);
    Ok(StatusCode::ACCEPTED.into_response())
}
