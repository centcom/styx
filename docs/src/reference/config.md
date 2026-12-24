# Configuration keys

Keys without a default are required. Every key can also be set from the environment, see [Configuration](../configuration/overview.md#environment-variables).

## Top level

| Key | Default | Meaning |
|---|---|---|
| `bind` | `"0.0.0.0:8080"` | Address to listen on. |
| `base_url` | none | Public URL of styx, ending with `/`. Needed for publishing. |
| `path_base` | none | Path prefix behind a proxy, starting with `/` and not ending with one. |

## `[storage]`

| Key | Default | Meaning |
|---|---|---|
| `database` | `"data/styx.db"` | SQLite database. |
| `blobs` | `"data/blobs"` | Content blobs. |
| `builds` | `"data/builds"` | Published builds, `<fork>/<version>/<file>`. The same layout as Robust.Cdn's `FileDiskPath`. |
| `packs` | `"data/packs"` | Stream packs. |

## `[cdn]`

| Key | Default | Meaning |
|---|---|---|
| `default_fork` | none | Fork served by the `/version/...` routes. |
| `blob_cache_mb` | `512` | Memory for cached blobs. |
| `version_cache_mb` | `64` | Memory for cached download indexes. |
| `ingest_threads` | `0` | Ingest threads, 0 for all cores. |
| `background_threads` | `0` | Threads for background work, 0 for half the cores. |
| `blob_compress` | `true` | Store blobs zstd compressed. |
| `blob_compress_level` | `18` | Final level of stored blobs. |
| `blob_compress_savings_threshold` | `10` | Bytes a compressed blob has to save to be stored compressed. |
| `fast_ingest` | `true` | Compress new blobs fast, recompress them in the background. |
| `fast_ingest_level` | `3` | Level for new blobs with `fast_ingest`. |
| `manifest_compress_level` | `18` | Level of stored content manifests. |
| `stream_compress` | `false` | Send downloads as one zstd stream. |
| `stream_compress_level` | `5` | Level of live stream compression. |
| `send_pre_compressed` | `true` | Send stored blobs as they are. |
| `auto_stream_compress_ratio` | `0.5` | Above 0, choose stream or pre-compressed per request by the share of files asked for. |
| `stream_packs` | `true` | Precompress full downloads of the latest versions. |
| `stream_pack_level` | `19` | Level of stream packs. |
| `stream_pack_chunk_kb` | `1024` | Size of the frames in a stream pack. |
| `stream_pack_versions` | `2` | How many latest versions per fork get packs. |
| `log_requests` | `false` | Log every download request. |

[Tuning](../configuration/tuning.md) and [How downloads are served](../operating/downloads.md) explain them.

## `[publish]`

| Key | Default | Meaning |
|---|---|---|
| `in_progress_timeout_minutes` | `60` | Unfinished publishes older than this are deleted. |
| `max_file_size_mb` | `2048` | Largest file a publish can upload. |

## `[logging]`

| Key | Default | Meaning |
|---|---|---|
| `level` | `"info"` | Default level. |
| `overrides` | `{}` | Level per target. |
| `console.enabled` | `true` | Log to stdout. |
| `console.ansi` | `true` | Colours. |
| `console.format` | `"full"` | `full`, `compact`, `pretty` or `json`. |
| `loki.enabled` | `true` | Send logs to Loki. Only when the `[logging.loki]` table exists. |
| `loki.endpoint` | | Loki's URL. |
| `loki.labels` | `{}` | Labels for every stream. |

## `[metrics]`

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `true` | Export metrics. |
| `bind` | none | Separate listener for `/metrics`. |
| `token` | none | Bearer token a scrape has to send. |

## `[github_oidc]`

Where GitHub Actions OIDC tokens come from. The defaults are github.com; change them only for GitHub Enterprise Server.

| Key | Default | Meaning |
|---|---|---|
| `issuer` | `"https://token.actions.githubusercontent.com"` | The `iss` a token has to have. |
| `jwks_url` | `"https://token.actions.githubusercontent.com/.well-known/jwks"` | GitHub's signing keys. Has to be `https`. |
| `leeway_secs` | `60` | Clock difference allowed for `exp`, `iat` and `nbf`, at most 600. |

## `[forks.<name>]`

| Key | Default | Meaning |
|---|---|---|
| `update_token` | none | Bearer token for publishing. Without one the fork accepts no publishes. |
| `client_zip_name` | `"SS14.Client"` | Name of the client zip, without `.zip`. |
| `server_zip_name` | `"SS14.Server_"` | Prefix of the server zips, followed by the platform. |
| `private` | `false` | Require basic auth for the manifest, build files and builds page. |
| `private_users` | `{}` | Table of user = password for a private fork. |
| `prune_builds_days` | `90` | Builds older than this are deleted. 0 keeps everything. |
| `prune_keep_latest` | `1` | Newest builds kept regardless of age. |
| `prune_content` | `false` | Also delete old client content. |
| `display_name` | the fork's name | Title of the builds page. |
| `builds_page_link` | none | Link shown on the builds page. |
| `builds_page_link_text` | none | Text of that link. |
| `notify_watchdogs` | `[]` | Watchdogs to notify of new builds: `watchdog_url`, `instance`, `api_token`. |
| `github_oidc` | none | Publishing with GitHub Actions OIDC tokens, see below. |

## `[forks.<name>.github_oidc]`

See [Forks](../configuration/forks.md#github-actions-oidc).

| Key | Default | Meaning |
|---|---|---|
| `repository_id` | | Id of the repository allowed to publish. |
| `repository_owner_id` | | Id of its owner. |
| `workflow` | | The workflow file allowed to publish, `.github/workflows/<file>`. |
| `refs` | | Branches allowed to publish, `refs/heads/<name>`. |
| `environment` | none | Environment the job has to run in. |
| `events` | `["push", "workflow_dispatch", "schedule"]` | `event_name`s allowed to publish. |
| `require_version_is_sha` | `false` | The version has to be the commit SHA of the run. |
| `audience` | `"<base_url>fork/<name>"` | What the token has to be made out to. |
