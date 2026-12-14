use std::{collections::HashMap, io::Write, path::PathBuf};

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use styx::{
    blob::BlobStore,
    ingest::{self, IngestOptions},
};
use tokio_util::sync::CancellationToken;

// STYX_BENCH_ZIP=SS14.Client.zip cargo bench --bench ingest
fn zip_path(dir: &std::path::Path) -> PathBuf {
    if let Ok(p) = std::env::var("STYX_BENCH_ZIP") {
        return p.into();
    }
    let path = dir.join("client.zip");
    let mut w = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    for i in 0..3000usize {
        w.start_file(
            format!("Resources/Prototypes/{i:05}.yml"),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        let body = format!("- type: entity\n  id: Thing{i}\n  name: thing number {i}\n")
            .repeat(i % 400 + 5);
        w.write_all(body.as_bytes()).unwrap();
    }
    w.finish().unwrap();
    path
}

fn bench(c: &mut Criterion) {
    let dir = tempfile::tempdir().unwrap();
    let path = zip_path(dir.path());
    let total: u64 = {
        let mut z = ingest::open_zip(&path).unwrap();
        ingest::list_files(&mut z)
            .unwrap()
            .iter()
            .map(|e| e.size)
            .sum()
    };
    let opts = IngestOptions {
        blob_compress: true,
        blob_compress_level: 18,
        savings_threshold: 10,
        manifest_compress_level: 18,
    };

    let mut g = c.benchmark_group("ingest");
    g.throughput(Throughput::Bytes(total));
    g.sample_size(10);
    g.bench_function("hash_zip", |b| b.iter(|| ingest::hash_zip(&path).unwrap()));
    g.bench_function("full_fresh_store", |b| {
        b.iter_batched(
            || tempfile::tempdir_in(dir.path()).unwrap(),
            |d| {
                let store = BlobStore::new(d.path(), 0).unwrap();
                ingest::ingest_zip(
                    &store,
                    &path,
                    opts,
                    &HashMap::new(),
                    None,
                    &CancellationToken::new(),
                )
                .unwrap()
            },
            BatchSize::PerIteration,
        )
    });

    let store = BlobStore::new(dir.path().join("warm"), 0).unwrap();
    let first = ingest::ingest_zip(
        &store,
        &path,
        opts,
        &HashMap::new(),
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    let known: HashMap<_, _> = first.entries.iter().map(|e| (e.hash, 0)).collect();
    let pre = ingest::hash_zip(&path).unwrap();
    g.bench_function("unchanged_rehash", |b| {
        b.iter(|| {
            ingest::ingest_zip(&store, &path, opts, &known, None, &CancellationToken::new())
                .unwrap()
        })
    });
    g.bench_function("unchanged_prehashed", |b| {
        b.iter(|| {
            ingest::ingest_zip(
                &store,
                &path,
                opts,
                &known,
                Some(&pre),
                &CancellationToken::new(),
            )
            .unwrap()
        })
    });
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
