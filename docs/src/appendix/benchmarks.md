# Benchmarks

Measured with a real `SS14.Client.zip` (8211 files, 385 MB), both on the same machine (20 threads, tmpfs): Robust.Cdn master on .NET 9 against a release build of styx. The load comes from `examples/loadgen.rs`.

| | Robust.Cdn | styx | |
|---|---|---|---|
| publish → version available | 33.2 s | 0.64 s | 52x |
| ingest, unchanged next version | 1.19 s | 0.46 s (0.09 s after publish) | 2.6x / 13x |
| `GET .../manifest`, 64 connections | 14 662 rps, **1.2% 500s** | 37 135 rps, 0 errors | 2.5x |
| partial update (300 random files), 32 connections | 647 rps, p99 138 ms | 1 083 rps, p99 82 ms | 1.7x |
| full download (stream zstd), 8 connections | 820 MiB/s, p50 3.1 s | 8 231 MiB/s, p50 0.30 s | 10x |

Full downloads come from stream packs. Without them styx does 1 055 MiB/s there. The 500s are the Robust.Cdn bug described in [Differences from Robust.Cdn](robust-cdn.md#bugs-fixed).

## Reproducing

```bash
cargo build --release --example loadgen
./target/release/examples/loadgen http://host/fork/wizards/version/1.0.0 partial 32 15
STYX_BENCH_ZIP=SS14.Client.zip cargo bench --bench ingest
cargo bench --bench download
```
