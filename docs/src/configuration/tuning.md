# Tuning

The defaults are fine for most CDNs. This page is for when you want to know what the `[cdn]` knobs do.

## Memory

- `blob_cache_mb` (512): blobs kept in memory, so popular files aren't read from disk each time.
- `version_cache_mb` (64): per-version download indexes kept in memory.

Both are upper bounds, not allocations.

## Threads

- `ingest_threads` (0 = all cores): threads that hash and compress a client zip during ingest.
- `background_threads` (0 = half the cores): threads for recompression and stream packs, so background work doesn't starve downloads.

## Compression of stored blobs

- `blob_compress` (true): store blobs compressed with zstd.
- `blob_compress_level` (18): the level blobs end up at.
- `blob_compress_savings_threshold` (10): a blob is stored compressed only if that saves more than this many bytes.
- `fast_ingest` (true) and `fast_ingest_level` (3): new blobs are compressed fast at first, so a version is available within a second of being published, then recompressed to `blob_compress_level` in the background. The recompressed blob goes to a new file and the old one is deleted an hour later, so downloads already running never see a file change under them.
- `manifest_compress_level` (18): the level of the stored content manifest.

## Downloads

How downloads are compressed, and the `stream_*`, `send_pre_compressed` and `auto_stream_compress_ratio` keys, are described in [How downloads are served](../operating/downloads.md).

## Logging requests

`log_requests` (false) logs every download request with its hash and size. It's for debugging a launcher, not for production.
