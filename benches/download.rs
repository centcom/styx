use std::sync::Arc;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use futures::StreamExt;
use styx::{
    blob::{BlobStore, Compression, blake2b},
    download::{self, EntryMeta, Mode},
};

fn fixture(dir: &std::path::Path, cache: u64) -> (Arc<BlobStore>, Arc<[EntryMeta]>, u64) {
    let store = BlobStore::new(dir, cache).unwrap();
    let mut seed = 42u64;
    let mut entries = Vec::new();
    let mut total = 0;
    for i in 0..4000usize {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let size = [200, 2_000, 8_000, 40_000, 300_000][(seed % 5) as usize] + i;
        let data: Vec<u8> = if i % 3 == 0 {
            (0..size)
                .map(|j| (j as u64 ^ seed).wrapping_mul(2654435761) as u8)
                .collect()
        } else {
            format!("entity {i} prototype yaml line {seed}\n")
                .repeat(size / 40 + 1)
                .into_bytes()[..size]
                .to_vec()
        };
        let hash = blake2b(&data);
        let comp = zstd::bulk::compress(&data, 3).unwrap();
        let (stored, compression) = if comp.len() + 10 < data.len() {
            (comp, Compression::Zstd)
        } else {
            (data.clone(), Compression::None)
        };
        store.write(&hash, 0, &stored).unwrap();
        total += size as u64;
        entries.push(EntryMeta {
            hash,
            size: size as u32,
            compression,
            stored_size: stored.len() as u32,
            variant: 0,
        });
    }
    (Arc::new(store), entries.into(), total)
}

async fn drain(
    store: Arc<BlobStore>,
    entries: Arc<[EntryMeta]>,
    req: Arc<[u32]>,
    mode: Mode,
) -> usize {
    let s = download::stream(store, entries, req, mode, None);
    futures::pin_mut!(s);
    let mut n = 0;
    while let Some(b) = s.next().await {
        n += b.unwrap().len();
    }
    n
}

fn bench(c: &mut Criterion) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for (label, cache) in [("ram", 4u64 << 30), ("disk", 0)] {
        let (store, entries, total) = fixture(&dir.path().join(label), cache);
        let all: Arc<[u32]> = (0..entries.len() as u32).collect();
        rt.block_on(drain(
            store.clone(),
            entries.clone(),
            all.clone(),
            Mode::PreCompressed,
        ));

        let mut g = c.benchmark_group(format!("download_{label}"));
        g.throughput(Throughput::Bytes(total));
        g.sample_size(20);
        for mode in [Mode::PreCompressed, Mode::Plain, Mode::Stream(5)] {
            g.bench_function(mode.label(), |b| {
                b.to_async(&rt)
                    .iter(|| drain(store.clone(), entries.clone(), all.clone(), mode))
            });
        }
        g.finish();
    }
}

criterion_group!(benches, bench);
criterion_main!(benches);
