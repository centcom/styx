use std::{collections::HashMap, path::Path};

use anyhow::Context;
use chrono::{DateTime, NaiveDateTime};
use futures::TryStreamExt;
use rayon::prelude::*;
use sqlx::{
    QueryBuilder, Sqlite, SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};

use crate::{blob::Hash, state::AppState};

async fn try_open(path: &Path, immutable: bool) -> Result<SqlitePool, sqlx::Error> {
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .immutable(immutable)
        .create_if_missing(false);
    let pool = SqlitePoolOptions::new()
        .max_connections(2)
        .connect_with(opts)
        .await?;
    sqlx::query("SELECT COUNT(*) FROM sqlite_master")
        .execute(&pool)
        .await?;
    Ok(pool)
}

fn wal_of(path: &Path) -> std::path::PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push("-wal");
    p.into()
}

async fn open_source(
    path: &Path,
    scratch: &Path,
) -> anyhow::Result<(SqlitePool, Option<tempfile::TempDir>)> {
    if !path.is_file() {
        anyhow::bail!("{} does not exist", path.display());
    }
    let err = match try_open(path, false).await {
        Ok(p) => return Ok((p, None)),
        Err(e) => e,
    };
    tracing::warn!(db = %path.display(), error = %err, "can't open source db in place");

    let wal = wal_of(path);
    if std::fs::metadata(&wal).is_ok_and(|m| m.len() > 0) {
        let tmp = tempfile::tempdir_in(scratch)
            .with_context(|| format!("create temp dir in {}", scratch.display()))?;
        let copy = tmp.path().join(path.file_name().unwrap());
        tracing::warn!(
            db = %path.display(),
            to = %copy.display(),
            "source has an unmerged -wal and its directory isn't writable, copying it"
        );
        tokio::fs::copy(path, &copy).await?;
        tokio::fs::copy(&wal, wal_of(&copy)).await?;
        let pool = try_open(&copy, false)
            .await
            .with_context(|| format!("open copy of {}", path.display()))?;
        return Ok((pool, Some(tmp)));
    }

    let pool = try_open(path, true).await.with_context(|| {
        format!(
            "open source db {} (original error: {err}). make sure the file is readable",
            path.display()
        )
    })?;
    Ok((pool, None))
}

pub fn parse_dotnet_time(s: &str) -> Option<i64> {
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Some(t.timestamp_millis());
    }
    let s = s.trim_end_matches('Z');
    [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
    ]
    .iter()
    .find_map(|f| NaiveDateTime::parse_from_str(s, f).ok())
    .map(|t| t.and_utc().timestamp_millis())
}

async fn fork_map(app: &AppState, src: &SqlitePool) -> anyhow::Result<HashMap<i64, i64>> {
    let rows: Vec<(i64, String)> = sqlx::query_as("SELECT Id, Name FROM Fork")
        .fetch_all(src)
        .await?;
    let mut map = HashMap::new();
    for (id, name) in rows {
        map.insert(id, crate::db::fork_id(&app.db, &name).await?);
    }
    Ok(map)
}

pub async fn run(
    app: &AppState,
    content: Option<&Path>,
    manifest: Option<&Path>,
) -> anyhow::Result<()> {
    if content.is_none() && manifest.is_none() {
        anyhow::bail!("pass --content-db and/or --manifest-db");
    }
    let scratch = app
        .cfg
        .storage
        .database
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .to_owned();
    if let Some(p) = content {
        let (src, _tmp) = open_source(p, &scratch).await?;
        import_content(app, &src)
            .await
            .with_context(|| format!("importing {}", p.display()))?;
    }
    if let Some(p) = manifest {
        let (src, _tmp) = open_source(p, &scratch).await?;
        import_manifest(app, &src)
            .await
            .with_context(|| format!("importing {}", p.display()))?;
    }
    Ok(())
}

async fn flush_blobs(
    app: &AppState,
    batch: &mut Vec<(i64, Vec<u8>, i64, i64, Vec<u8>)>,
    ids: &mut HashMap<i64, i64>,
) -> anyhow::Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    let mut rows = std::mem::take(batch);
    let mut known = HashMap::new();
    for chunk in rows.chunks(900) {
        let mut q = QueryBuilder::<Sqlite>::new("SELECT hash, id FROM content WHERE hash IN (");
        let mut sep = q.separated(", ");
        for (_, hash, ..) in chunk {
            sep.push_bind(hash);
        }
        q.push(")");
        known.extend(
            q.build_query_as::<(Vec<u8>, i64)>()
                .fetch_all(&app.db)
                .await?,
        );
    }
    // a blob styx already has may be stored differently, maybe recompressed
    // into another variant: keep it as it is
    rows.retain(|(old, hash, ..)| match known.get(hash) {
        Some(&id) => {
            ids.insert(*old, id);
            false
        }
        None => true,
    });

    let (blobs, pool) = (app.blobs.clone(), app.pool.clone());
    let rows = tokio::task::spawn_blocking(move || {
        pool.install(|| {
            rows.par_iter().try_for_each(|(_, hash, _, _, data)| {
                let h = Hash::try_from(hash.as_slice()).context("bad hash")?;
                blobs.write(&h, 0, data)?;
                anyhow::Ok(())
            })
        })?;
        anyhow::Ok(rows)
    })
    .await??;

    let mut tx = app.db.begin().await?;
    for (old, hash, size, comp, data) in &rows {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO content (hash, size, compression, stored_size) VALUES (?, ?, ?, ?) RETURNING id",
        )
        .bind(hash)
        .bind(size)
        .bind(comp)
        .bind(data.len() as i64)
        .fetch_one(&mut *tx)
        .await?;
        ids.insert(*old, id);
    }
    tx.commit().await?;
    Ok(())
}

async fn import_content(app: &AppState, src: &SqlitePool) -> anyhow::Result<()> {
    let forks = fork_map(app, src).await?;

    tracing::info!("importing blobs");
    let mut ids = HashMap::new();
    let mut batch = Vec::new();
    let mut batch_bytes = 0usize;
    let mut total_bytes = 0u64;
    {
        let mut rows = sqlx::query_as::<_, (i64, Vec<u8>, i64, i64, Vec<u8>)>(
            "SELECT Id, Hash, Size, Compression, Data FROM Content",
        )
        .fetch(src);
        while let Some(row) = rows.try_next().await? {
            batch_bytes += row.4.len();
            total_bytes += row.4.len() as u64;
            batch.push(row);
            if batch.len() >= 4000 || batch_bytes >= 128 << 20 {
                flush_blobs(app, &mut batch, &mut ids).await?;
                batch_bytes = 0;
                tracing::info!(blobs = ids.len(), mib = total_bytes >> 20, "progress");
            }
        }
    }
    flush_blobs(app, &mut batch, &mut ids).await?;
    app.blobs.sync()?;
    tracing::info!(blobs = ids.len(), mib = total_bytes >> 20, "blobs imported");

    let versions: Vec<(i64, i64, String, String, Vec<u8>, Vec<u8>, i64)> = sqlx::query_as(
        "SELECT Id, ForkId, Version, CAST(TimeAdded AS TEXT), ManifestHash, ManifestData, CountDistinctBlobs FROM ContentVersion",
    )
    .fetch_all(src)
    .await?;
    let mut vmap = HashMap::new();
    for (old, fork, version, time, mhash, mdata, distinct) in versions {
        let Some(&fork_id) = forks.get(&fork) else {
            continue;
        };
        let id: Option<i64> = sqlx::query_scalar(
            "INSERT INTO content_version (fork_id, version, time_added, manifest_hash, manifest_data, count_distinct_blobs) \
             VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(fork_id)
        .bind(&version)
        .bind(parse_dotnet_time(&time).unwrap_or_else(crate::db::now_ms))
        .bind(mhash)
        .bind(mdata)
        .bind(distinct)
        .fetch_optional(&app.db)
        .await?;
        match id {
            Some(id) => {
                vmap.insert(old, id);
            }
            None => tracing::warn!(version, "content version already exists, skipping"),
        }
    }

    let mut entries = sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT VersionId, ManifestIdx, CAST(ContentId AS INTEGER) FROM ContentManifestEntry",
    )
    .fetch(src);
    let mut buf: Vec<(i64, i64, i64)> = Vec::with_capacity(3000);
    let mut count = 0u64;
    let mut tx = app.db.begin().await?;
    while let Some((v, idx, c)) = entries.try_next().await? {
        let (Some(&v), Some(&c)) = (vmap.get(&v), ids.get(&c)) else {
            continue;
        };
        buf.push((v, idx, c));
        if buf.len() == 3000 {
            insert_entries(&mut tx, &buf).await?;
            count += buf.len() as u64;
            buf.clear();
        }
    }
    insert_entries(&mut tx, &buf).await?;
    count += buf.len() as u64;
    tx.commit().await?;
    tracing::info!(
        versions = vmap.len(),
        entries = count,
        "content versions imported"
    );
    Ok(())
}

async fn insert_entries(
    tx: &mut sqlx::Transaction<'_, Sqlite>,
    rows: &[(i64, i64, i64)],
) -> anyhow::Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut q = QueryBuilder::<Sqlite>::new(
        "INSERT OR IGNORE INTO content_manifest_entry (version_id, manifest_idx, content_id) ",
    );
    q.push_values(rows, |mut b, (v, i, c)| {
        b.push_bind(v).push_bind(i).push_bind(c);
    });
    q.build().execute(&mut **tx).await?;
    Ok(())
}

async fn import_manifest(app: &AppState, src: &SqlitePool) -> anyhow::Result<()> {
    let forks = fork_map(app, src).await?;
    let versions: Vec<(i64, String, i64, String, String, Vec<u8>, Option<String>, Option<i64>)> = sqlx::query_as(
        "SELECT Id, Name, ForkId, CAST(PublishedTime AS TEXT), ClientFileName, ClientSha256, EngineVersion, \
         CAST(Available AS INTEGER) FROM ForkVersion",
    )
    .fetch_all(src)
    .await?;
    let mut vmap = HashMap::new();
    for (old, name, fork, time, client, sha, engine, available) in versions {
        let Some(&fork_id) = forks.get(&fork) else {
            continue;
        };
        let id: Option<i64> = sqlx::query_scalar(
            "INSERT INTO fork_version (fork_id, name, published_time, client_file_name, client_sha256, engine_version, available) \
             VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(fork_id)
        .bind(&name)
        .bind(parse_dotnet_time(&time).unwrap_or_else(crate::db::now_ms))
        .bind(client)
        .bind(sha)
        .bind(engine)
        .bind(available.unwrap_or(0) != 0)
        .fetch_optional(&app.db)
        .await?;
        if let Some(id) = id {
            vmap.insert(old, id);
        }
    }

    let servers: Vec<(i64, String, String, Vec<u8>, Option<i64>)> = sqlx::query_as(
        "SELECT ForkVersionId, Platform, FileName, Sha256, FileSize FROM ForkVersionServerBuild",
    )
    .fetch_all(src)
    .await?;
    let mut n = 0;
    for (v, platform, file, sha, size) in servers {
        let Some(&v) = vmap.get(&v) else { continue };
        sqlx::query(
            "INSERT OR IGNORE INTO fork_version_server_build (fork_version_id, platform, file_name, sha256, file_size) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(v)
        .bind(platform)
        .bind(file)
        .bind(sha)
        .bind(size)
        .execute(&app.db)
        .await?;
        n += 1;
    }
    tracing::info!(
        versions = vmap.len(),
        server_builds = n,
        "manifest imported"
    );
    check_build_files(app).await
}

async fn check_build_files(app: &AppState) -> anyhow::Result<()> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT f.name, fv.name, fv.client_file_name FROM fork_version fv JOIN fork f ON f.id = fv.fork_id \
         UNION ALL SELECT f.name, fv.name, sb.file_name FROM fork_version_server_build sb \
         JOIN fork_version fv ON fv.id = sb.fork_version_id JOIN fork f ON f.id = fv.fork_id",
    )
    .fetch_all(&app.db)
    .await?;
    let missing = rows
        .iter()
        .map(|(fork, version, file)| app.version_dir(fork, version).join(file))
        .filter(|p| !p.is_file())
        .inspect(|p| tracing::warn!(path = %p.display(), "build file is missing on disk"))
        .count();
    if missing > 0 {
        tracing::warn!(
            missing,
            builds = %app.cfg.storage.builds.display(),
            "some build files are missing, copy the c# FileDiskPath contents into storage.builds"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_dotnet_time;

    #[test]
    fn times() {
        let a = parse_dotnet_time("2024-05-01 10:20:30.1234567").unwrap();
        let b = parse_dotnet_time("2024-05-01 10:20:30").unwrap();
        assert_eq!(a - b, 123);
        assert!(parse_dotnet_time("2024-05-01T10:20:30Z").is_some());
    }
}
