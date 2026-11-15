use std::sync::atomic::{AtomicU64, Ordering};

use rayon::prelude::*;

use crate::{
    blob::{Compression, Hash, blake2b},
    state::AppState,
};

pub async fn run(app: &AppState) -> anyhow::Result<u64> {
    let rows: Vec<(Vec<u8>, i64, i64, i64)> =
        sqlx::query_as("SELECT hash, size, compression, variant FROM content")
            .fetch_all(&app.db)
            .await?;
    let total = rows.len();
    let (blobs, pool) = (app.blobs.clone(), app.pool.clone());
    let bad = tokio::task::spawn_blocking(move || {
        let done = AtomicU64::new(0);
        pool.install(|| {
            rows.par_iter()
                .filter(|(hash, size, comp, variant)| {
                    let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                    if n.is_multiple_of(10_000) {
                        tracing::info!("verified {n}/{total}");
                    }
                    let Ok(h) = Hash::try_from(hash.as_slice()) else {
                        return true;
                    };
                    let ok = std::fs::read(blobs.path(&h, *variant as u16))
                        .and_then(|d| match Compression::from_i64(*comp) {
                            Compression::Zstd => zstd::bulk::decompress(&d, *size as usize),
                            Compression::None => Ok(d),
                        })
                        .map(|d| d.len() == *size as usize && blake2b(&d) == h)
                        .unwrap_or(false);
                    if !ok {
                        tracing::error!(hash = hex::encode_upper(h), "corrupted or missing blob");
                    }
                    !ok
                })
                .count() as u64
        })
    })
    .await?;
    tracing::info!(total, bad, "verify done");
    Ok(bad)
}
