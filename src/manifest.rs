use std::{collections::BTreeMap, sync::Arc};

use bytes::Bytes;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;

use crate::state::{App, ForkManifest};

#[derive(Serialize)]
struct ManifestData {
    builds: BTreeMap<String, Build>,
}

#[derive(Serialize)]
struct Build {
    time: String,
    client: Artifact,
    server: BTreeMap<String, Artifact>,
}

#[derive(Serialize)]
struct Artifact {
    url: String,
    sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<i64>,
}

pub fn format_time(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

pub async fn rebuild(app: &App, fork: &str) -> anyhow::Result<()> {
    // two rebuilds at once could otherwise store the older one last
    let _guard = app.manifest_rebuild.lock().await;
    let versions: Vec<(i64, String, i64, String, Vec<u8>)> = sqlx::query_as(
        "SELECT fv.id, fv.name, fv.published_time, fv.client_file_name, fv.client_sha256 \
         FROM fork_version fv JOIN fork f ON f.id = fv.fork_id \
         WHERE f.name = ? AND fv.available",
    )
    .bind(fork)
    .fetch_all(&app.db)
    .await?;

    let servers: Vec<(i64, String, String, Vec<u8>, Option<i64>)> = sqlx::query_as(
        "SELECT sb.fork_version_id, sb.platform, sb.file_name, sb.sha256, sb.file_size \
         FROM fork_version_server_build sb \
         JOIN fork_version fv ON fv.id = sb.fork_version_id \
         JOIN fork f ON f.id = fv.fork_id \
         WHERE f.name = ? AND fv.available",
    )
    .bind(fork)
    .fetch_all(&app.db)
    .await?;

    let mut by_version: BTreeMap<i64, BTreeMap<String, Artifact>> = BTreeMap::new();
    let names: BTreeMap<i64, &str> = versions.iter().map(|v| (v.0, v.1.as_str())).collect();
    for (vid, platform, file, sha, size) in servers {
        let Some(name) = names.get(&vid) else {
            continue;
        };
        by_version.entry(vid).or_default().insert(
            platform,
            Artifact {
                url: app.base_url(&format!("fork/{fork}/version/{name}/file/{file}")),
                sha256: hex::encode_upper(sha),
                size,
            },
        );
    }

    let mut data = ManifestData {
        builds: BTreeMap::new(),
    };
    for (id, name, time, client_file, client_sha) in versions {
        let build = Build {
            time: format_time(time),
            client: Artifact {
                url: app.base_url(&format!("fork/{fork}/version/{name}/file/{client_file}")),
                sha256: hex::encode_upper(client_sha),
                size: None,
            },
            server: by_version.remove(&id).unwrap_or_default(),
        };
        data.builds.insert(name, build);
    }

    let json = Bytes::from(serde_json::to_vec(&data)?);
    let etag = format!("\"{}\"", hex::encode(&crate::blob::blake2b(&json)[..12]));
    metrics::gauge!("styx_fork_builds", "fork" => fork.to_owned()).set(data.builds.len() as f64);
    app.manifests
        .write()
        .unwrap()
        .insert(fork.to_owned(), Arc::new(ForkManifest { json, etag }));
    Ok(())
}

pub async fn rebuild_all(app: &App) -> anyhow::Result<()> {
    for fork in app.cfg.forks.keys() {
        rebuild(app, fork).await?;
    }
    Ok(())
}
