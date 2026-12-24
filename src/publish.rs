use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::{
    config::ForkConfig,
    ingest::{self, HashedZip},
    state::App,
};

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct VersionMeta {
    #[serde(alias = "Version")]
    pub version: String,
    #[serde(alias = "EngineVersion")]
    pub engine_version: String,
    #[serde(default, alias = "SourceUrl")]
    pub source_url: Option<String>,
    #[serde(default, alias = "SourceCommitId")]
    pub source_commit_id: Option<String>,
    #[serde(default, alias = "SourceBranchName")]
    pub source_branch_name: Option<String>,
    #[serde(default, alias = "EngineSourceUrl")]
    pub engine_source_url: Option<String>,
    #[serde(default, alias = "EngineSourceCommitId")]
    pub engine_source_commit_id: Option<String>,
    #[serde(default, alias = "EngineSourceBranchName")]
    pub engine_source_branch_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Client,
    Server(String),
}

pub fn classify(cfg: &ForkConfig, name: &str) -> Option<Kind> {
    if name.strip_suffix(".zip") == Some(cfg.client_zip_name.as_str()) {
        return Some(Kind::Client);
    }
    let rid = name
        .strip_prefix(cfg.server_zip_name.as_str())?
        .strip_suffix(".zip")?;
    crate::names::is_valid_name(rid).then(|| Kind::Server(rid.to_owned()))
}

#[derive(Serialize)]
struct BuildJson<'a> {
    download: String,
    version: &'a str,
    hash: String,
    fork_id: &'a str,
    engine_version: &'a str,
    manifest_url: String,
    manifest_download_url: String,
    manifest_hash: String,
    built_on_source_url: Option<&'a str>,
    built_on_commit_id: Option<&'a str>,
    built_on_branch_name: Option<&'a str>,
    built_on_engine_url: Option<&'a str>,
    built_on_engine_commit_id: Option<&'a str>,
    built_on_engine_branch_name: Option<&'a str>,
}

pub fn sha256_file(path: &Path) -> io::Result<([u8; 32], u64)> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut len = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        len += n as u64;
        h.update(&buf[..n]);
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&h.finalize());
    Ok((out, len))
}

pub fn inject_build_json(path: &Path, json: &[u8]) -> anyhow::Result<()> {
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let file = OpenOptions::new().read(true).write(true).open(path)?;
    let mut zip = ZipArchive::new(&file)?;
    if zip.index_for_name("build.json").is_none() {
        drop(zip);
        let mut w = ZipWriter::new_append(file)?;
        w.start_file("build.json", opts)?;
        w.write_all(json)?;
        w.finish()?;
        return Ok(());
    }

    let name = path.file_name().unwrap().to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    let mut w = ZipWriter::new(BufWriter::new(File::create(&tmp)?));
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i)?;
        if f.name()? == "build.json" {
            continue;
        }
        w.raw_copy_file(f)?;
    }
    w.start_file("build.json", opts)?;
    w.write_all(json)?;
    w.finish()?
        .into_inner()
        .map_err(|e| e.into_error())?
        .sync_all()?;
    fs::rename(&tmp, path)?;
    Ok(())
}

struct Prepared {
    client_name: String,
    client_sha: [u8; 32],
    servers: Vec<(String, String, [u8; 32], u64)>,
    hashed: Arc<HashedZip>,
    client_path: PathBuf,
}

fn prepare(
    base_url: &str,
    fork: &str,
    meta: &VersionMeta,
    files: &[(Kind, PathBuf)],
) -> anyhow::Result<Prepared> {
    let client_path = files
        .iter()
        .find(|(k, _)| *k == Kind::Client)
        .map(|(_, p)| p.clone())
        .ok_or_else(|| anyhow::anyhow!("no client zip"))?;
    let client_name = client_path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let (hashed, sha) = rayon::join(
        || ingest::hash_zip(&client_path),
        || sha256_file(&client_path),
    );
    let hashed = Arc::new(hashed?);
    let (client_sha, _) = sha?;

    let json = serde_json::to_vec(&BuildJson {
        download: format!("{base_url}fork/{{FORK_ID}}/version/{{FORK_VERSION}}/file/{client_name}"),
        version: &meta.version,
        hash: hex::encode_upper(client_sha),
        fork_id: fork,
        engine_version: &meta.engine_version,
        manifest_url: format!("{base_url}fork/{{FORK_ID}}/version/{{FORK_VERSION}}/manifest"),
        manifest_download_url: format!(
            "{base_url}fork/{{FORK_ID}}/version/{{FORK_VERSION}}/download"
        ),
        manifest_hash: hex::encode_upper(hashed.manifest_hash),
        built_on_source_url: meta.source_url.as_deref(),
        built_on_commit_id: meta.source_commit_id.as_deref(),
        built_on_branch_name: meta.source_branch_name.as_deref(),
        built_on_engine_url: meta.engine_source_url.as_deref(),
        built_on_engine_commit_id: meta.engine_source_commit_id.as_deref(),
        built_on_engine_branch_name: meta.engine_source_branch_name.as_deref(),
    })?;

    let servers = files
        .par_iter()
        .filter_map(|(k, p)| match k {
            Kind::Server(rid) => Some((rid, p)),
            Kind::Client => None,
        })
        .map(|(rid, p)| {
            inject_build_json(p, &json)?;
            let (sha, size) = sha256_file(p)?;
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            Ok((rid.clone(), name, sha, size))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;

    Ok(Prepared {
        client_name,
        client_sha,
        servers,
        hashed,
        client_path,
    })
}

pub async fn finalize(
    app: &App,
    fork: &str,
    meta: &VersionMeta,
    files: Vec<(Kind, PathBuf)>,
    in_progress: bool,
    publisher: &str,
) -> anyhow::Result<bool> {
    let base = app.cfg.base_url.clone().unwrap_or_default();
    let (fork_s, meta_c, pool) = (fork.to_owned(), meta.clone(), app.pool.clone());
    let p = tokio::task::spawn_blocking(move || {
        pool.install(|| prepare(&base, &fork_s, &meta_c, &files))
    })
    .await??;

    let fork_id = crate::db::fork_id(&app.db, fork).await?;
    let mut tx = app.db.begin().await?;
    let vid: i64 = sqlx::query_scalar(
        "INSERT INTO fork_version (fork_id, name, published_time, client_file_name, client_sha256, engine_version, publisher) \
         VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(fork_id)
    .bind(&meta.version)
    .bind(crate::db::now_ms())
    .bind(&p.client_name)
    .bind(&p.client_sha[..])
    .bind(&meta.engine_version)
    .bind(publisher)
    .fetch_one(&mut *tx)
    .await?;
    for (rid, name, sha, size) in &p.servers {
        sqlx::query(
            "INSERT INTO fork_version_server_build (fork_version_id, platform, file_name, sha256, file_size) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(vid)
        .bind(rid)
        .bind(name)
        .bind(&sha[..])
        .bind(*size as i64)
        .execute(&mut *tx)
        .await?;
    }
    if in_progress {
        sqlx::query("DELETE FROM publish_in_progress WHERE fork_id = ? AND version = ?")
            .bind(fork_id)
            .bind(&meta.version)
            .execute(&mut *tx)
            .await?;
    }
    // content left over from a pruned build or an interrupted publish: ingest
    // skips versions that have content, so reuse it or have it ingested again
    let content: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT manifest_hash FROM content_version WHERE fork_id = ? AND version = ?",
    )
    .bind(fork_id)
    .bind(&meta.version)
    .fetch_optional(&mut *tx)
    .await?;
    let ready = match content {
        Some(hash) if hash == p.hashed.manifest_hash => {
            sqlx::query("UPDATE fork_version SET available = 1 WHERE id = ?")
                .bind(vid)
                .execute(&mut *tx)
                .await?;
            true
        }
        Some(_) => {
            sqlx::query("DELETE FROM content_version WHERE fork_id = ? AND version = ?")
                .bind(fork_id)
                .bind(&meta.version)
                .execute(&mut *tx)
                .await?;
            false
        }
        None => false,
    };
    tx.commit().await?;

    app.versions.invalidate(fork, &meta.version).await;
    if ready {
        crate::manifest::rebuild(app, fork).await?;
    } else {
        app.prehash.put(&p.client_path, p.hashed);
    }
    Ok(ready)
}

pub async fn version_exists(app: &App, fork: &str, version: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM fork_version fv JOIN fork f ON f.id = fv.fork_id WHERE f.name = ? AND fv.name = ?)",
    )
    .bind(fork)
    .bind(version)
    .fetch_one(&app.db)
    .await
}

pub async fn abort(app: &App, fork: &str, version: &str) -> anyhow::Result<()> {
    tracing::debug!(fork, version, "aborting publish");
    sqlx::query(
        "DELETE FROM publish_in_progress WHERE version = ? AND fork_id IN (SELECT id FROM fork WHERE name = ?)",
    )
    .bind(version)
    .bind(fork)
    .execute(&app.db)
    .await?;
    remove_dir(app.version_dir(fork, version)).await
}

pub async fn remove_dir(dir: PathBuf) -> anyhow::Result<()> {
    match tokio::fs::remove_dir_all(&dir).await {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

pub fn extract_artifacts(
    archive: &Path,
    cfg: &ForkConfig,
    dir: &Path,
) -> anyhow::Result<Option<Vec<(Kind, PathBuf)>>> {
    let mut zip = ingest::open_zip(archive)?;
    let mut items = Vec::new();
    for i in 0..zip.len() {
        let name = zip.by_index_raw(i)?.name()?.into_owned();
        if let Some(kind) = classify(cfg, &name) {
            items.push((i, name, kind));
        }
    }
    if !items.iter().any(|(_, _, k)| *k == Kind::Client) {
        return Ok(None);
    }
    fs::create_dir_all(dir)?;
    let out = items
        .into_par_iter()
        .map_init(
            || zip.clone(),
            |zip, (i, name, kind)| {
                let base = name.rsplit('/').next().unwrap_or(&name);
                if !crate::names::is_valid_name(base) {
                    tracing::trace!(name, "skipping artifact with invalid name");
                    return Ok(None);
                }
                let path = dir.join(base);
                let mut out = BufWriter::with_capacity(1 << 20, File::create(&path)?);
                io::copy(&mut zip.by_index(i)?, &mut out)?;
                out.flush()?;
                Ok(Some((kind, path)))
            },
        )
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(Some(out.into_iter().flatten().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_names() {
        let cfg = ForkConfig::default();
        assert_eq!(classify(&cfg, "SS14.Client.zip"), Some(Kind::Client));
        assert_eq!(
            classify(&cfg, "SS14.Server_linux-x64.zip"),
            Some(Kind::Server("linux-x64".into()))
        );
        assert_eq!(classify(&cfg, "SS14.Client.zip.part"), None);
        assert_eq!(classify(&cfg, "random.zip"), None);
        assert_eq!(classify(&cfg, "SS14.Server_a/b.zip"), None);
        assert_eq!(classify(&cfg, "SS14.Server_.zip"), None);
    }
}
