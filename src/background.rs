use std::{
    collections::HashSet,
    fs::File,
    io::{BufWriter, Write},
    time::{Duration, Instant},
};

use rayon::prelude::*;

use crate::{
    blob::{BlobStore, Compression, Hash, Variant},
    db::now_ms,
    download::{EntryMeta, Pack, PackChunk},
    state::AppState,
};

pub const RETIRE_GRACE: Duration = Duration::from_secs(3600);

pub fn spawn(app: AppState) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(600));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = app.bg_trigger.notified() => {}
                _ = app.shutdown.cancelled() => break,
            }
            if let Err(e) = run_once(&app).await {
                tracing::error!(error = ?e, "background job failed");
            }
        }
    });
}

pub async fn run_once(app: &AppState) -> anyhow::Result<()> {
    if app.cfg.cdn.stream_packs {
        build_packs(app).await?;
    }
    recompress(app).await?;
    purge_retired(app);
    Ok(())
}

// only safe before anything is served: a download may still read an old variant
pub async fn sweep_stale_blobs(app: &AppState) -> anyhow::Result<u64> {
    let live = crate::ingest::known_hashes(&app.db).await?;
    let blobs = app.blobs.clone();
    Ok(tokio::task::spawn_blocking(move || {
        let stale = blobs
            .walk()
            .filter(|(h, v, _)| live.get(h).is_some_and(|lv| lv != v))
            .map(|(_, _, p)| p);
        stale
            .chain(blobs.temp_files())
            .filter(|p| std::fs::remove_file(p).is_ok())
            .count() as u64
    })
    .await?)
}

fn purge_retired(app: &AppState) {
    let mut r = app.retired.lock().unwrap();
    r.retain(|(h, v, at)| {
        if at.elapsed() < RETIRE_GRACE {
            return true;
        }
        let _ = app.blobs.remove(h, *v);
        false
    });
}

fn read_plain(
    store: &BlobStore,
    dec: &mut zstd::bulk::Decompressor<'static>,
    hash: &Hash,
    variant: Variant,
    compression: Compression,
    size: usize,
) -> anyhow::Result<Vec<u8>> {
    let data = std::fs::read(store.path(hash, variant))?;
    Ok(match compression {
        Compression::Zstd => dec.decompress(&data, size)?,
        Compression::None => data,
    })
}

pub async fn recompress(app: &AppState) -> anyhow::Result<u64> {
    let c = &app.cfg.cdn;
    if !c.blob_compress {
        return Ok(0);
    }
    let (target, threshold) = (c.blob_compress_level, c.blob_compress_savings_threshold);
    let mut total = 0u64;
    let started = Instant::now();
    loop {
        if app.shutdown.is_cancelled() {
            break;
        }
        let rows: Vec<(i64, Vec<u8>, i64, i64, i64)> = sqlx::query_as(
            "SELECT id, hash, size, compression, variant FROM content \
             WHERE level > 0 AND level < ? ORDER BY id DESC LIMIT 512",
        )
        .bind(target)
        .fetch_all(&app.db)
        .await?;
        if rows.is_empty() {
            break;
        }

        let (blobs, pool) = (app.blobs.clone(), app.bg_pool.clone());
        let done = tokio::task::spawn_blocking(move || {
            pool.install(|| {
                rows.into_par_iter()
                    .map_init(
                        || {
                            (
                                zstd::bulk::Decompressor::new().unwrap(),
                                zstd::bulk::Compressor::new(target).unwrap(),
                            )
                        },
                        |(dec, comp), (id, hash, size, compression, variant)| {
                            let h = Hash::try_from(hash.as_slice())?;
                            let v = variant as Variant;
                            let plain = read_plain(
                                &blobs,
                                dec,
                                &h,
                                v,
                                Compression::from_i64(compression),
                                size as usize,
                            )?;
                            let packed = comp.compress(&plain)?;
                            let (data, c) = if packed.len() + threshold < plain.len() {
                                (packed, Compression::Zstd)
                            } else {
                                (plain, Compression::None)
                            };
                            let nv = v.wrapping_add(1).max(1);
                            blobs.write(&h, nv, &data)?;
                            anyhow::Ok((id, h, v, nv, c, data.len() as i64))
                        },
                    )
                    .collect::<anyhow::Result<Vec<_>>>()
            })
            .and_then(|r| {
                blobs.sync()?;
                Ok(r)
            })
        })
        .await??;

        let mut tx = app.db.begin().await?;
        let mut swapped = Vec::with_capacity(done.len());
        for (id, h, old, new, c, stored) in done {
            let n = sqlx::query(
                "UPDATE content SET compression = ?, stored_size = ?, level = ?, variant = ? \
                 WHERE id = ? AND variant = ?",
            )
            .bind(c as i64)
            .bind(stored)
            .bind(target)
            .bind(new as i64)
            .bind(id)
            .bind(old as i64)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if n == 1 {
                swapped.push((h, old));
            } else {
                let _ = app.blobs.remove(&h, new);
            }
        }
        tx.commit().await?;
        app.versions.invalidate_all();
        total += swapped.len() as u64;
        metrics::counter!("styx_recompressed_blobs_total").increment(swapped.len() as u64);
        let now = Instant::now();
        app.retired
            .lock()
            .unwrap()
            .extend(swapped.into_iter().map(|(h, v)| (h, v, now)));
    }
    if total > 0 {
        tracing::info!(
            blobs = total,
            secs = format!("{:.1}", started.elapsed().as_secs_f64()),
            "recompressed blobs"
        );
    }
    Ok(total)
}

fn plan_chunks(entries: &[EntryMeta], target: u64) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let (mut first, mut raw) = (0u32, 0u64);
    for (i, e) in entries.iter().enumerate() {
        raw += 4 + e.size as u64;
        if raw >= target {
            out.push((first, i as u32 + 1 - first));
            first = i as u32 + 1;
            raw = 0;
        }
    }
    if (first as usize) < entries.len() {
        out.push((first, entries.len() as u32 - first));
    }
    out
}

fn build_pack_file(
    store: &BlobStore,
    entries: &[EntryMeta],
    path: &std::path::Path,
    level: i32,
    target: u64,
) -> anyhow::Result<(Vec<PackChunk>, u64)> {
    let plan = plan_chunks(entries, target);
    let mut out = BufWriter::with_capacity(1 << 20, File::create(path)?);
    let mut chunks = Vec::with_capacity(plan.len());
    let (mut offset, mut raw_total) = (0u64, 0u64);
    for window in plan.chunks(64) {
        let frames = window
            .par_iter()
            .map_init(
                || {
                    (
                        zstd::bulk::Decompressor::new().unwrap(),
                        zstd::bulk::Compressor::new(level).unwrap(),
                    )
                },
                |(dec, comp), &(first, count)| {
                    let mut raw = Vec::new();
                    for e in &entries[first as usize..(first + count) as usize] {
                        raw.extend_from_slice(&(e.size as i32).to_le_bytes());
                        raw.extend(read_plain(
                            store,
                            dec,
                            &e.hash,
                            e.variant,
                            e.compression,
                            e.size as usize,
                        )?);
                    }
                    anyhow::Ok((raw.len() as u64, comp.compress(&raw)?))
                },
            )
            .collect::<anyhow::Result<Vec<_>>>()?;
        for (&(first, count), (raw, frame)) in window.iter().zip(frames) {
            out.write_all(&frame)?;
            chunks.push(PackChunk {
                first,
                count,
                offset,
                len: frame.len() as u32,
            });
            offset += frame.len() as u64;
            raw_total += raw;
        }
    }
    out.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    Ok((chunks, raw_total))
}

pub async fn build_packs(app: &AppState) -> anyhow::Result<()> {
    let c = &app.cfg.cdn;
    tokio::fs::create_dir_all(&app.cfg.storage.packs).await?;
    for fork in app.cfg.forks.keys() {
        let wanted: Vec<(i64, String, Option<i64>)> = sqlx::query_as(
            "SELECT cv.id, cv.version, sp.level FROM content_version cv \
             JOIN fork f ON f.id = cv.fork_id \
             LEFT JOIN stream_pack sp ON sp.version_id = cv.id \
             WHERE f.name = ? ORDER BY cv.time_added DESC, cv.id DESC LIMIT ?",
        )
        .bind(fork)
        .bind(c.stream_pack_versions as i64)
        .fetch_all(&app.db)
        .await?;
        let keep: HashSet<i64> = wanted.iter().map(|w| w.0).collect();

        let stale: Vec<(i64, String)> = sqlx::query_as(
            "SELECT sp.version_id, sp.file FROM stream_pack sp \
             JOIN content_version cv ON cv.id = sp.version_id \
             JOIN fork f ON f.id = cv.fork_id WHERE f.name = ?",
        )
        .bind(fork)
        .fetch_all(&app.db)
        .await?;
        for (vid, file) in stale.into_iter().filter(|(v, _)| !keep.contains(v)) {
            sqlx::query("DELETE FROM stream_pack WHERE version_id = ?")
                .bind(vid)
                .execute(&app.db)
                .await?;
            let _ = tokio::fs::remove_file(app.cfg.storage.packs.join(file)).await;
        }

        for (vid, version, level) in wanted {
            if level == Some(c.stream_pack_level as i64) || app.shutdown.is_cancelled() {
                continue;
            }
            if let Err(e) = build_pack(app, fork, &version, vid).await {
                tracing::error!(fork, version, error = ?e, "failed to build stream pack");
            }
        }
    }
    Ok(())
}

async fn build_pack(app: &AppState, fork: &str, version: &str, vid: i64) -> anyhow::Result<()> {
    let Some(info) = app.versions.get(&app.db, fork, version).await? else {
        return Ok(());
    };
    let started = Instant::now();
    let c = &app.cfg.cdn;
    let name = format!("{vid}-{}.pack", now_ms());
    let path = app.cfg.storage.packs.join(&name);
    let (blobs, pool, entries, p) = (
        app.blobs.clone(),
        app.bg_pool.clone(),
        info.entries.clone(),
        path.clone(),
    );
    let (level, target) = (c.stream_pack_level, (c.stream_pack_chunk_kb as u64) << 10);
    let res = tokio::task::spawn_blocking(move || {
        pool.install(|| build_pack_file(&blobs, &entries, &p, level, target))
    })
    .await?;
    let (chunks, raw) = match res {
        Ok(r) => r,
        Err(e) => {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
    };
    let packed: u64 = chunks.iter().map(|c| c.len as u64).sum();

    let old: Option<String> =
        sqlx::query_scalar("SELECT file FROM stream_pack WHERE version_id = ?")
            .bind(vid)
            .fetch_optional(&app.db)
            .await?;
    sqlx::query(
        "INSERT INTO stream_pack (version_id, file, level, created, chunks) VALUES (?, ?, ?, ?, ?) \
         ON CONFLICT (version_id) DO UPDATE SET file = excluded.file, level = excluded.level, \
         created = excluded.created, chunks = excluded.chunks",
    )
    .bind(vid)
    .bind(&name)
    .bind(level)
    .bind(now_ms())
    .bind(Pack::encode_index(&chunks))
    .execute(&app.db)
    .await?;
    if let Some(old) = old {
        let _ = tokio::fs::remove_file(app.cfg.storage.packs.join(old)).await;
    }
    app.versions.invalidate(fork, version).await;
    metrics::counter!("styx_stream_packs_built_total", "fork" => fork.to_owned()).increment(1);
    tracing::info!(
        fork,
        version,
        chunks = chunks.len(),
        raw_mib = raw >> 20,
        packed_mib = packed >> 20,
        secs = format!("{:.1}", started.elapsed().as_secs_f64()),
        "stream pack built"
    );
    Ok(())
}
