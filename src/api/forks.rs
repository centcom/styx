use askama::Template;
use axum::{
    body::Body,
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse},
};
use chrono::{DateTime, Utc};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::{
    auth,
    error::{ApiResult, AppError},
};
use crate::{names::is_valid_name, state::AppState};

pub async fn manifest(
    State(app): State<AppState>,
    Path(fork): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    auth::basic(&app.cfg, &fork, &headers)?;
    let m = app
        .fork_manifest(&fork)
        .ok_or_else(|| AppError::not_found(""))?;
    let etag = HeaderValue::try_from(m.etag.as_str())?;
    if headers.get(header::IF_NONE_MATCH) == Some(&etag) {
        return Ok((StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response());
    }
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            (header::ETAG, etag),
        ],
        Body::from(m.json.clone()),
    )
        .into_response())
}

pub async fn file(
    State(app): State<AppState>,
    Path((fork, version, file)): Path<(String, String, String)>,
    req: Request,
) -> ApiResult {
    if file.contains(['/', '\\', '\0']) || file == ".." || file == "." {
        return Err(AppError::bad_request(""));
    }
    auth::basic(&app.cfg, &fork, req.headers())?;
    if !is_valid_name(&version) || !crate::publish::version_exists(&app, &fork, &version).await? {
        return Err(AppError::not_found(""));
    }
    let path = app.version_dir(&fork, &version).join(&file);
    let mut resp = ServeFile::new(&path).oneshot(req).await?.map(Body::new);
    if resp.status() == StatusCode::NOT_FOUND {
        tracing::warn!(path = %path.display(), "build file is missing on disk");
    }
    if resp.status().is_success() {
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/zip"),
        );
        metrics::counter!("styx_build_file_downloads_total", "fork" => fork).increment(1);
    }
    Ok(resp)
}

struct Server {
    platform: String,
    url: String,
    size: Option<String>,
}

struct Build {
    name: String,
    time_iso: String,
    time_human: String,
    engine_version: Option<String>,
    servers: Vec<Server>,
}

#[derive(Template)]
#[template(path = "builds.html")]
struct BuildsPage<'a> {
    display_name: &'a str,
    link: Option<&'a str>,
    link_text: &'a str,
    manifest_url: String,
    latest: Option<&'a Build>,
    old: &'a [Build],
}

fn show_rid(rid: &str) -> String {
    match rid {
        "win-x64" => "Windows x64 (Intel, AMD)",
        "win-arm64" => "Windows ARM64 (Snapdragon, etc)",
        "linux-x64" => "Linux x64 (Intel, AMD)",
        "linux-arm64" => "Linux ARM64 (Snapdragon, etc)",
        "osx-x64" => "macOS x64 (Intel)",
        "osx-arm64" => "macOS ARM64 (Apple Silicon)",
        "freebsd-x64" => "FreeBSD x64 (Intel, AMD)",
        "freebsd-arm64" => "FreeBSD ARM64 (Snapdragon, etc)",
        _ => rid,
    }
    .to_owned()
}

pub fn format_bytes(bytes: u64) -> String {
    const SUFFIXES: [&str; 9] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB", "ZiB", "YiB"];
    let mut d = bytes as f64;
    let mut i = 0;
    while i < SUFFIXES.len() - 1 && d >= 1024.0 {
        d /= 1024.0;
        i += 1;
    }
    let s = format!("{:.2}", d);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("{s} {}", SUFFIXES[i])
}

pub async fn build_page(
    State(app): State<AppState>,
    Path(fork): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let fc = auth::basic(&app.cfg, &fork, &headers)?;
    let pb = app.cfg.path_base();

    let versions: Vec<(i64, String, i64, Option<String>)> = sqlx::query_as(
        "SELECT fv.id, fv.name, fv.published_time, fv.engine_version \
         FROM fork_version fv JOIN fork f ON f.id = fv.fork_id \
         WHERE f.name = ? AND fv.available ORDER BY fv.published_time DESC LIMIT 50",
    )
    .bind(&fork)
    .fetch_all(&app.db)
    .await?;

    let mut builds = Vec::with_capacity(versions.len());
    for (id, name, time, engine_version) in versions {
        let servers: Vec<(String, String, Option<i64>)> = sqlx::query_as(
            "SELECT platform, file_name, file_size FROM fork_version_server_build \
             WHERE fork_version_id = ? ORDER BY platform",
        )
        .bind(id)
        .fetch_all(&app.db)
        .await?;
        let t = DateTime::<Utc>::from_timestamp_millis(time).unwrap_or_default();
        builds.push(Build {
            time_iso: crate::manifest::format_time(time),
            time_human: t.format("%A, %-d %B %Y %H:%M").to_string(),
            servers: servers
                .into_iter()
                .map(|(platform, file, size)| Server {
                    url: format!("{pb}/fork/{fork}/version/{name}/file/{file}"),
                    platform: show_rid(&platform),
                    size: size.map(|s| format_bytes(s as u64)),
                })
                .collect(),
            name,
            engine_version,
        });
    }

    let display_name = fc.display_name.as_deref().unwrap_or(&fork);
    let page = BuildsPage {
        display_name,
        link: fc.builds_page_link.as_deref(),
        link_text: fc.builds_page_link_text.as_deref().unwrap_or(""),
        manifest_url: format!("{pb}/fork/{fork}/manifest"),
        latest: builds.first(),
        old: builds.get(1..).unwrap_or_default(),
    };
    Ok(Html(page.render()?).into_response())
}

#[cfg(test)]
mod tests {
    use super::format_bytes;

    #[test]
    fn bytes() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1024), "1 KiB");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(55_697_032), "53.12 MiB");
    }
}
