use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use futures::StreamExt;

#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    Full,
    Partial,
    Manifest,
}

fn rng(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!(
            "usage: loadgen <base .../fork/F/version/V> <full|partial|manifest> [concurrency=16] [secs=15]"
        );
        std::process::exit(2);
    }
    let base = args[1].trim_end_matches('/').to_owned();
    let scenario = match args[2].as_str() {
        "full" => Scenario::Full,
        "partial" => Scenario::Partial,
        "manifest" => Scenario::Manifest,
        s => anyhow::bail!("unknown scenario {s}"),
    };
    let conc: usize = args.get(3).map_or(Ok(16), |s| s.parse())?;
    let secs: u64 = args.get(4).map_or(Ok(15), |s| s.parse())?;

    let client = reqwest::Client::builder()
        .pool_max_idle_per_host(conc)
        .build()?;
    let manifest = client
        .get(format!("{base}/manifest"))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let files = manifest.lines().count() - 1;
    eprintln!("{files} files in manifest, {conc} workers, {secs}s");

    let reqs = Arc::new(AtomicU64::new(0));
    let bytes = Arc::new(AtomicU64::new(0));
    let errors = Arc::new(AtomicU64::new(0));
    let lat = Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
    let deadline = Instant::now() + Duration::from_secs(secs);

    let tasks: Vec<_> = (0..conc)
        .map(|w| {
            let (client, base, reqs, bytes, errors, lat) = (
                client.clone(),
                base.clone(),
                reqs.clone(),
                bytes.clone(),
                errors.clone(),
                lat.clone(),
            );
            tokio::spawn(async move {
                let mut seed = 0x9E3779B97F4A7C15u64 ^ (w as u64 + 1);
                while Instant::now() < deadline {
                    let t = Instant::now();
                    let req = match scenario {
                        Scenario::Manifest => client
                            .get(format!("{base}/manifest"))
                            .header("accept-encoding", "zstd"),
                        _ => {
                            let mut idx: Vec<i32> = (0..files as i32).collect();
                            if scenario == Scenario::Partial {
                                for i in (1..idx.len()).rev() {
                                    idx.swap(i, (rng(&mut seed) % (i as u64 + 1)) as usize);
                                }
                                idx.truncate(300.min(files));
                            }
                            let body: Vec<u8> = idx.iter().flat_map(|i| i.to_le_bytes()).collect();
                            client
                                .post(format!("{base}/download"))
                                .header("content-type", "application/octet-stream")
                                .header("x-robust-download-protocol", "1")
                                .header("accept-encoding", "zstd")
                                .body(body)
                        }
                    };
                    let ok = async {
                        let r = req.send().await?.error_for_status()?;
                        let mut s = r.bytes_stream();
                        let mut n = 0u64;
                        while let Some(c) = s.next().await {
                            n += c?.len() as u64;
                        }
                        anyhow::Ok(n)
                    }
                    .await;
                    match ok {
                        Ok(n) => {
                            bytes.fetch_add(n, Ordering::Relaxed);
                            reqs.fetch_add(1, Ordering::Relaxed);
                            lat.lock().unwrap().push(t.elapsed().as_micros() as u64);
                        }
                        Err(e) => {
                            if errors.fetch_add(1, Ordering::Relaxed) < 3 {
                                eprintln!("error: {e}");
                            }
                        }
                    }
                }
            })
        })
        .collect();
    let started = Instant::now();
    for t in tasks {
        t.await?;
    }
    let el = started.elapsed().as_secs_f64();
    let mut l = lat.lock().unwrap().clone();
    l.sort_unstable();
    let p = |q: f64| {
        l.get(((l.len() as f64 * q) as usize).min(l.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0) as f64
            / 1000.0
    };
    let n = reqs.load(Ordering::Relaxed);
    println!(
        "reqs={n} errors={} rps={:.1} wire={:.1} MiB/s p50={:.1}ms p90={:.1}ms p99={:.1}ms",
        errors.load(Ordering::Relaxed),
        n as f64 / el,
        bytes.load(Ordering::Relaxed) as f64 / el / 1048576.0,
        p(0.5),
        p(0.9),
        p(0.99)
    );
    Ok(())
}
