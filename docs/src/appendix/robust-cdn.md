# Differences from Robust.Cdn

Styx speaks the same protocol, so clients can't tell the two apart. Inside, it's built differently, and it fixes bugs that Robust.Cdn has.

## Inside

- Blobs are files on disk (`blobs/ab/cd/<hash>`), and SQLite only keeps the metadata, in one database instead of two.
- The per-version download index and popular blobs are cached in memory.
- Downloads are streamed in batches, with the CPU work on a separate thread pool, pipelined with the network.
- `Content-Length` is sent when the size is known.
- Ingest hashes and compresses files in parallel, and reuses the hashes it computed while the zip was being published.
- New blobs are compressed fast and recompressed in the background, so a version is available within a second. See [Tuning](../configuration/tuning.md).
- Full downloads of the latest versions are served from precompressed stream packs. See [How downloads are served](../operating/downloads.md#stream-packs).
- The fork manifest is kept in memory and served with an `ETag` and gzip or brotli.
- Build files support range requests.
- Publishing can be authorized with GitHub Actions OIDC tokens, pinned to a repository, workflow and branch, so no publish secret has to be stored. See [Forks](../configuration/forks.md#github-actions-oidc).

## Bugs fixed

- Version and file names were checked with a regex that wasn't anchored, so `../x` passed, which allowed path traversal through `publish/file`.
- A fork without an `UpdateToken` accepted `Bearer ` with an empty token.
- Ingest looked up versions without their fork, so a version name used in two forks was only ever ingested in one of them.
- Pruning deleted every build older than N days, the latest one included. Styx keeps `prune_keep_latest` builds.
- Client content was never deleted. Styx has `prune_content` and `styx gc` for that.
- An interrupted `publish/file` left a partial file behind, and every retry got a `409`.
- One broken zip stopped the ingest of all versions after it.
- `GET .../manifest` answered with a `500` under concurrent requests: Robust.Cdn's `GetManifest` opens a transaction it never closes, and the pooled connection goes back dirty.

## Not carried over

- Configuration from environment variables in the C# image's format (`Manifest__Forks__...`). Styx has its own `STYX_*` variables.
- Windows. Styx is built and tested on Linux.
