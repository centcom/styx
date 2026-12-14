use std::{
    collections::HashSet,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant, SystemTime},
};

use sqlx::Row;

use crate::{
    blob::Hash,
    db::now_ms,
    ingest::{self, Ingested},
    manifest, publish,
    state::AppState,
};

const STRAY_GRACE: Duration = Duration::from_secs(15 * 60);

pub fn spawn(app: AppState) {
    for (fork, notify) in &app.ingest_triggers {
        notify.notify_one();
        let (app, fork, notify) = (app.clone(), fork.clone(), notify.clone());
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = notify.notified() => {}
                    _ = app.shutdown.cancelled() => break,
                }
                if let Err(e) = ingest_fork(&app, &fork).await {
                    tracing::error!(fork, error = ?e, "ingest failed");
                }
            }
        });
    }

    let a = app.clone();
    tokio::spawn(periodic(
        a,
        Duration::from_secs(24 * 3600),
        |app| async move { prune_all(&app).await },
    ));
    let a = app.clone();
    tokio::spawn(periodic(a, Duration::from_secs(600), |app| async move {
        delete_timed_out_publishes(&app).await
    }));
}

async fn periodic<F, Fut>(app: AppState, every: Duration, f: F)
where
    F: Fn(AppState) -> Fut,
    Fut: Future<Output = anyhow::Result<()>>,
{
    let mut tick = tokio::time::interval(every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = app.shutdown.cancelled() => break,
        }
        if let Err(e) = f(app.clone()).await {
            tracing::error!(error = ?e, "periodic job failed");
        }
    }
}

fn scan_new_versions(
    dir: &std::path::Path,
    client_zip: &str,
    skip: &HashSet<String>,
) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(String, SystemTime)> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            if name.starts_with('.') || skip.contains(&name) {
                return None;
            }
            if !e.path().join(client_zip).is_file() {
                tracing::warn!(version = name, "on-disk version is missing client zip");
                return None;
            }
            let mtime = e.metadata().ok()?.modified().ok()?;
            Some((name, mtime))
        })
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.1));
    found.into_iter().map(|(n, _)| n).collect()
}

pub async fn ingest_fork(app: &AppState, fork: &str) -> anyhow::Result<usize> {
    let Some(cfg) = app.cfg.fork(fork) else {
        return Ok(0);
    };
    let _guard = app.gc_lock.read().await;
    let fork_id = crate::db::fork_id(&app.db, fork).await?;

    let mut skip: HashSet<String> = sqlx::query_scalar(
        "SELECT version FROM publish_in_progress WHERE fork_id = ? \
         UNION SELECT version FROM content_version WHERE fork_id = ?",
    )
    .bind(fork_id)
    .bind(fork_id)
    .fetch_all(&app.db)
    .await?
    .into_iter()
    .collect();
    skip.insert(".tmp".into());
    skip.extend(app.publishing(fork));

    let client_zip = format!("{}.zip", cfg.client_zip_name);
    let dir = app.fork_dir(fork);
    let cz = client_zip.clone();
    let new = tokio::task::spawn_blocking(move || scan_new_versions(&dir, &cz, &skip)).await?;
    if new.is_empty() {
        return Ok(0);
    }
    tracing::info!(fork, count = new.len(), "ingesting new versions");

    let mut known = Arc::new(ingest::known_hashes(&app.db).await?);
    let mut done = 0;
    for version in new {
        if app.shutdown.is_cancelled() {
            break;
        }
        let started = Instant::now();
        let path = app.version_dir(fork, &version).join(&client_zip);
        let prehashed = app.prehash.take(&path);
        let (blobs, pool, opts, k) = (
            app.blobs.clone(),
            app.pool.clone(),
            app.ingest_options(),
            known.clone(),
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        let token = app.shutdown.clone();
        let watcher = tokio::spawn(async move {
            token.cancelled().await;
            c2.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        let res = tokio::task::spawn_blocking(move || {
            pool.install(|| {
                ingest::ingest_zip(&blobs, &path, opts, &k, prehashed.as_deref(), &cancel)
            })
        })
        .await;
        watcher.abort();

        let ing: Ingested = match res? {
            Ok(i) => i,
            Err(e) => {
                tracing::error!(fork, version, error = ?e, "failed to ingest version");
                metrics::counter!("styx_ingest_failures_total", "fork" => fork.to_owned())
                    .increment(1);
                continue;
            }
        };
        if let Err(e) = ingest::store_version(&app.db, fork_id, &version, &ing).await {
            tracing::error!(fork, version, error = ?e, "failed to store version");
            metrics::counter!("styx_ingest_failures_total", "fork" => fork.to_owned()).increment(1);
            continue;
        }
        let k = Arc::make_mut(&mut known);
        k.extend(
            ing.entries
                .iter()
                .filter(|e| e.written.is_some())
                .map(|e| (e.hash, 0)),
        );

        let secs = started.elapsed().as_secs_f64();
        let f = fork.to_owned();
        metrics::counter!("styx_ingest_versions_total", "fork" => f.clone()).increment(1);
        metrics::counter!("styx_ingest_new_blobs_total", "fork" => f.clone())
            .increment(ing.new_blobs as u64);
        metrics::counter!("styx_ingest_new_bytes_total", "fork" => f.clone())
            .increment(ing.new_bytes);
        metrics::histogram!("styx_ingest_duration_seconds", "fork" => f).record(secs);
        tracing::info!(
            fork,
            version,
            files = ing.entries.len(),
            new_blobs = ing.new_blobs,
            new_mib = ing.new_bytes / (1 << 20),
            total_mib = ing.total_bytes / (1 << 20),
            secs = format!("{secs:.2}"),
            "version ingested"
        );
        manifest::rebuild(app, fork).await?;
        done += 1;
    }

    if done > 0 {
        app.bg_trigger.notify_one();
        let (app, fork) = (app.clone(), fork.to_owned());
        tokio::spawn(async move { notify_watchdogs(&app, &fork).await });
    }
    Ok(done)
}

pub async fn notify_watchdogs(app: &AppState, fork: &str) {
    let Some(cfg) = app.cfg.fork(fork) else {
        return;
    };
    if cfg.notify_watchdogs.is_empty() {
        return;
    }
    tracing::info!(fork, "notifying watchdogs of update");
    let tasks = cfg.notify_watchdogs.iter().map(|wd| async move {
        let base = wd.watchdog_url.trim_end_matches('/');
        let url = format!("{base}/instances/{}/update", wd.instance);
        for (attempt, delay) in [0u64, 2, 10].into_iter().enumerate() {
            tokio::time::sleep(Duration::from_secs(delay)).await;
            let res = app
                .http
                .post(&url)
                .basic_auth(&wd.instance, Some(&wd.api_token))
                .timeout(Duration::from_secs(30))
                .send()
                .await;
            let err = match res {
                Ok(r) if r.status().is_success() => {
                    metrics::counter!("styx_watchdog_notify_total", "result" => "ok").increment(1);
                    tracing::debug!(url, "watchdog notified");
                    return;
                }
                Ok(r) => format!("{}: {}", r.status(), r.text().await.unwrap_or_default()),
                Err(e) => e.to_string(),
            };
            tracing::warn!(url, attempt, error = err, "watchdog notify failed");
        }
        metrics::counter!("styx_watchdog_notify_total", "result" => "failed").increment(1);
    });
    futures::future::join_all(tasks).await;
}

pub async fn prune_all(app: &AppState) -> anyhow::Result<()> {
    let mut total = 0;
    for fork in app.cfg.forks.keys() {
        total += prune_fork(app, fork).await?;
    }
    tracing::info!(pruned = total, "pruned old manifest builds");
    if app.cfg.forks.values().any(|f| f.prune_content) {
        let r = gc(app, false, true).await?;
        tracing::info!(?r, "content gc done");
    }
    Ok(())
}

pub async fn prune_fork(app: &AppState, fork: &str) -> anyhow::Result<usize> {
    let cfg = &app.cfg.forks[fork];
    if cfg.prune_builds_days == 0 {
        return Ok(0);
    }
    let cutoff = now_ms() - cfg.prune_builds_days as i64 * 86_400_000;
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT fv.id, fv.name FROM fork_version fv JOIN fork f ON f.id = fv.fork_id \
         WHERE f.name = ?1 AND fv.published_time < ?2 AND fv.id NOT IN ( \
             SELECT fv2.id FROM fork_version fv2 JOIN fork f2 ON f2.id = fv2.fork_id \
             WHERE f2.name = ?1 AND fv2.available ORDER BY fv2.published_time DESC, fv2.id DESC LIMIT ?3)",
    )
    .bind(fork)
    .bind(cutoff)
    .bind(cfg.prune_keep_latest as i64)
    .fetch_all(&app.db)
    .await?;
    for (id, name) in &rows {
        tracing::debug!(fork, version = name, "pruning build");
        publish::remove_dir(app.version_dir(fork, name)).await?;
        sqlx::query("DELETE FROM fork_version WHERE id = ?")
            .bind(id)
            .execute(&app.db)
            .await?;
    }
    if !rows.is_empty() {
        manifest::rebuild(app, fork).await?;
    }
    Ok(rows.len())
}

pub async fn delete_timed_out_publishes(app: &AppState) -> anyhow::Result<()> {
    let cutoff = now_ms() - app.cfg.publish.in_progress_timeout_minutes as i64 * 60_000;
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT f.name, p.version FROM publish_in_progress p JOIN fork f ON f.id = p.fork_id WHERE p.start_time < ?",
    )
    .bind(cutoff)
    .fetch_all(&app.db)
    .await?;
    for (fork, version) in &rows {
        let Some(_guard) = app.lock_publish(fork, version) else {
            continue;
        };
        tracing::info!(fork, version, "deleting timed out publish");
        publish::abort(app, fork, version).await?;
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct GcReport {
    pub versions: u64,
    pub blobs: u64,
    pub bytes: u64,
    pub stray_files: u64,
}

// live: the server is running, so downloads may still read what gets removed
pub async fn gc(app: &AppState, dry_run: bool, live: bool) -> anyhow::Result<GcReport> {
    let _guard = app.gc_lock.write().await;
    let mut report = GcReport::default();

    for (fork, cfg) in &app.cfg.forks {
        if !cfg.prune_content || cfg.prune_builds_days == 0 {
            continue;
        }
        let cutoff = now_ms() - cfg.prune_builds_days as i64 * 86_400_000;
        let sql = format!(
            "{} FROM content_version WHERE id IN ( \
                SELECT cv.id FROM content_version cv JOIN fork f ON f.id = cv.fork_id \
                WHERE f.name = ?1 AND cv.time_added < ?2 \
                AND NOT EXISTS (SELECT 1 FROM fork_version fv WHERE fv.fork_id = cv.fork_id AND fv.name = cv.version) \
                AND cv.id NOT IN (SELECT id FROM content_version WHERE fork_id = cv.fork_id ORDER BY time_added DESC, id DESC LIMIT ?3))",
            if dry_run { "SELECT COUNT(*)" } else { "DELETE" }
        );
        let q = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(fork)
            .bind(cutoff)
            .bind(cfg.prune_keep_latest.max(1) as i64);
        report.versions += if dry_run {
            q.fetch_one(&app.db).await?.get::<i64, _>(0) as u64
        } else {
            q.execute(&app.db).await?.rows_affected()
        };
    }

    let orphans: Vec<(i64, Vec<u8>, i64, i64)> = sqlx::query_as(
        "SELECT id, hash, stored_size, variant FROM content c \
         WHERE NOT EXISTS (SELECT 1 FROM content_manifest_entry e WHERE e.content_id = c.id)",
    )
    .fetch_all(&app.db)
    .await?;
    for (id, hash, size, variant) in &orphans {
        report.blobs += 1;
        report.bytes += *size as u64;
        if dry_run {
            continue;
        }
        sqlx::query("DELETE FROM content WHERE id = ?")
            .bind(id)
            .execute(&app.db)
            .await?;
        if let Ok(h) = Hash::try_from(hash.as_slice()) {
            if live {
                app.retired
                    .lock()
                    .unwrap()
                    .push((h, *variant as u16, std::time::Instant::now()));
            } else {
                app.blobs.remove(&h, *variant as u16)?;
            }
        }
    }

    let live = Arc::new(ingest::known_hashes(&app.db).await?);
    let packs: HashSet<String> = sqlx::query_scalar("SELECT file FROM stream_pack")
        .fetch_all(&app.db)
        .await?
        .into_iter()
        .collect();
    let blobs = app.blobs.clone();
    let packs_dir = app.cfg.storage.packs.clone();
    let retired: HashSet<(Hash, crate::blob::Variant)> = app
        .retired
        .lock()
        .unwrap()
        .iter()
        .map(|(h, v, _)| (*h, *v))
        .collect();
    report.stray_files = tokio::task::spawn_blocking(move || {
        let old = |p: &std::path::Path| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > STRAY_GRACE)
        };
        let mut n = 0;
        let mut kill = |path: &std::path::Path| {
            n += 1;
            if !dry_run {
                let _ = std::fs::remove_file(path);
            }
        };
        for (h, v, path) in blobs.walk() {
            if live.get(&h) != Some(&v) && !retired.contains(&(h, v)) && old(&path) {
                kill(&path);
            }
        }
        for e in std::fs::read_dir(&packs_dir)
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = e.file_name().to_string_lossy().into_owned();
            if !packs.contains(&name) && old(&e.path()) {
                kill(&e.path());
            }
        }
        n
    })
    .await?;

    if !dry_run {
        app.versions.invalidate_all();
    }
    Ok(report)
}
