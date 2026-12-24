# HTTP API

The routes are the same as Robust.Cdn's. With `path_base` set, each one also answers under that prefix. A trailing slash is ignored.

## Content

Used by the launcher. No authentication, even for private forks.

| Route | |
|---|---|
| `GET /fork/{fork}/version/{version}/manifest` | The content manifest. Hash in `X-Manifest-Hash`, zstd when accepted. |
| `OPTIONS /fork/{fork}/version/{version}/download` | Supported download protocol versions. |
| `POST /fork/{fork}/version/{version}/download` | Files by manifest index: the body is little-endian `i32` indexes, `Content-Type: application/octet-stream`, `X-Robust-Download-Protocol: 1`. |
| `GET /version/{version}/manifest`, `OPTIONS`/`POST /version/{version}/download` | The same for `cdn.default_fork`, for old launchers. |

## Builds

Used by game servers and watchdogs. Private forks need basic auth with one of their `private_users`.

| Route | |
|---|---|
| `GET /fork/{fork}/manifest` | The fork manifest JSON, with `ETag`, gzip or brotli when accepted. |
| `GET /fork/{fork}/version/{version}/file/{file}` | A build zip. Range requests work. |
| `GET /fork/{fork}` | The builds page. |

## Publishing

Need `Authorization: Bearer <token>` with the fork's `update_token` or a GitHub Actions OIDC token. See [Publishing builds](../operating/publishing.md).

| Route | |
|---|---|
| `POST /fork/{fork}/publish/start` | Starts a publish. JSON with `version`, `engineVersion` and optional source fields. |
| `POST /fork/{fork}/publish/file` | Uploads one file. Headers `Robust-Cdn-Publish-File` and `Robust-Cdn-Publish-Version`. |
| `POST /fork/{fork}/publish/finish` | Finishes it. JSON with `version`. |
| `POST /fork/{fork}/publish` | One-shot publish of a zip of artifacts from `archive`, a URL. |
| `POST /fork/{fork}/control/update` | Ingests versions found on disk. Answers `202` at once. |

Successful publish requests answer `204`. A version that already exists, or that another request is publishing right now, is a `409`; a missing or wrong token a `401`, with the reason in the body. A version that isn't the commit SHA with `require_version_is_sha` is a `403`, and `503` means styx couldn't get GitHub's signing keys to check an OIDC token.

## Service

| Route | |
|---|---|
| `GET /health` | `ok`, for health checks. |
| `GET /control/status` | `{"status": "OK", "version": ..., "contentVersions": ...}`, or a `500` when the database doesn't answer. |
| `GET /metrics` | Prometheus metrics, unless `metrics.bind` moves them to their own listener. See [Metrics and Grafana](../monitoring/metrics.md). |
