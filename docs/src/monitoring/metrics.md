# Metrics and Grafana

Styx exports Prometheus metrics at `/metrics`:

```toml
[metrics]
enabled = true
bind = "127.0.0.1:9100"
token = "a-random-string"
```

Without `bind`, `/metrics` is served on the main port next to the API. With it, styx opens a separate listener just for metrics, which keeps them off a public port. With `token`, a scrape has to send `Authorization: Bearer <token>`.

## What's exported

HTTP:

- `styx_http_requests_total{route, method, status}`
- `styx_http_request_duration_seconds{route, method}`, a histogram

Downloads:

- `styx_manifest_requests_total{fork}`: content manifests served
- `styx_download_requests_total{fork, mode}`, `styx_download_files_total{fork, mode}`: download requests and the files in them, by mode (`stream`, `pre`, `plain`)
- `styx_download_bytes_sent_total{fork, mode}`, `styx_download_uncompressed_bytes_total{fork, mode}`
- `styx_download_pack_bytes_total`: bytes sent from stream packs
- `styx_download_errors_total`
- `styx_build_file_downloads_total{fork}`: server build files

Content and blobs:

- `styx_content_versions{fork}`, `styx_fork_builds{fork}`
- `styx_blobs`, `styx_blobs_stored_bytes`, `styx_blobs_uncompressed_bytes`
- `styx_blob_cache_entries`, `styx_blob_cache_bytes`, `styx_blob_cache_hits_total`, `styx_blob_cache_misses_total`

Ingest and background work:

- `styx_ingest_versions_total{fork}`, `styx_ingest_failures_total{fork}`
- `styx_ingest_new_blobs_total{fork}`, `styx_ingest_new_bytes_total{fork}`
- `styx_ingest_duration_seconds{fork}`, a histogram
- `styx_recompressed_blobs_total`, `styx_stream_packs_built_total{fork}`

Publishing and watchdogs:

- `styx_publish_total{fork, kind}`, where `kind` is `multi` or `oneshot`
- `styx_publish_auth_failures_total{fork, reason}`: publish requests turned down. `reason` is `header` or `token` for a missing or wrong token, `mixed` for a publish continued with another kind of token than it was started with, `jwks` when GitHub's keys couldn't be fetched, `version` for `require_version_is_sha`, and for an OIDC token the check that failed: `alg`, `key`, `signature`, `claims`, `iss`, `aud`, `exp`, `nbf`, `repository`, `ref`, `workflow`, `environment`, `event` or `run`
- `styx_watchdog_notify_total{result}`, where `result` is `ok` or `failed`

And `styx_build_info{version}`, always 1.

## Grafana

`grafana/dashboards/styx.json` is a dashboard for all of this: builds per fork, the blob store and its cache, requests and latency by route, download traffic by mode, 5xx errors, ingest times, watchdog notifications and styx's logs from Loki. The compose file provisions it together with the Prometheus and Loki data sources.

To use it with your own Grafana, import the JSON and pick your Prometheus and Loki data sources.
