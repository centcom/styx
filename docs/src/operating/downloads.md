# How downloads are served

There are two kinds of downloads: server builds and client content.

## Server builds

Game servers and watchdogs read the fork manifest at `/fork/<fork>/manifest`, a JSON list of builds with the URL and SHA-256 of every zip. Styx keeps it in memory and rebuilds it after every change, sends it with an `ETag` so an unchanged manifest costs a `304`, and gzip or brotli compresses it when the client accepts that.

The zips themselves are files under `storage.builds`, served at `/fork/<fork>/version/<version>/file/<name>` with range requests, so an interrupted download can resume. The server zips carry a `build.json` that styx adds when the build is published, see [Publishing builds](publishing.md).

## Client content

The launcher doesn't download the client zip. It fetches the version's content manifest, a list of every file with its blake2b hash, from `/fork/<fork>/version/<version>/manifest`, compares it with what it has, and asks `/fork/<fork>/version/<version>/download` for the files it's missing by their index in the manifest. A fresh install asks for all of them.

The manifest comes with its hash in `X-Manifest-Hash`, zstd compressed when the launcher accepts that. Styx streams the requested files back in batches: blobs are read and recompressed on a separate thread pool while the previous batch is being sent, so a slow client doesn't hold a thread, and the response has a `Content-Length` whenever the size is known in advance.

## Compression

The files of a download response come in one of three forms (the keys in this section and the next are in `[cdn]`):

- **stream**: the whole response is one zstd stream, compressed at `stream_compress_level` (5);
- **pre-compressed**: each blob is sent as stored, compressed or not;
- **plain**: everything uncompressed.

`stream_compress` (false) and `send_pre_compressed` (true) pick one of them. With `auto_stream_compress_ratio` (0.5) above zero, styx decides per request instead: when the launcher asks for more than that share of a version's files, as for a fresh install, it streams; otherwise, as for an update, it sends blobs pre-compressed. Stream compression is only used when the launcher accepts zstd.

## Stream packs

A full download would mean compressing the whole client live for every new player. Instead, for the latest `stream_pack_versions` (2) versions of each fork styx compresses the content once, in manifest order, into zstd frames of about `stream_pack_chunk_kb` (1024) KiB at `stream_pack_level` (19). zstd frames can be concatenated, so a full download is just those frames sent back to back, and the parts of a request that no frame covers are compressed live. Packs are built in the background shortly after a version is ingested and are stored in `storage.packs`.

Set `stream_packs = false` to turn them off.
