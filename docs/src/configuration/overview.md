# Configuration

Styx reads one TOML file, `styx.toml` in the working directory unless you pass `--config` or set `STYX_CONFIG`. The repository's `styx.example.toml` is a commented example to start from.

A complete, minimal file:

```toml
bind = "0.0.0.0:8080"
base_url = "https://cdn.example.com/"

[storage]
database = "data/styx.db"
blobs = "data/blobs"
builds = "data/builds"
packs = "data/packs"

[cdn]
default_fork = "wizards"

[forks.wizards]
update_token = "replace-with: openssl rand -hex 32"
```

The top-level keys:

- `bind`: the address styx listens on.
- `base_url`: the public URL of styx, ending with `/`. Build URLs in the manifest and in `build.json` start with it. Without it styx still serves content, but publishing fails.
- `path_base`: set it when a proxy serves styx under a path such as `/cdn`. Styx answers both with and without the prefix.

And the sections:

- `[storage]`: where the database, the blobs, the published builds and the stream packs live. Styx creates them on start.
- `[cdn]`: the fork that the old `/version/...` routes serve, caches, compression and background work. See [Tuning](tuning.md).
- `[publish]`: how long an unfinished publish is kept and how big an uploaded file can be.
- `[logging]`: see [Logging](../monitoring/logging.md).
- `[metrics]`: see [Metrics and Grafana](../monitoring/metrics.md).
- `[forks.<name>]`: one table per fork. At least one is required. See [Forks](forks.md).

[Configuration keys](../reference/config.md) lists every key with its default. Unknown keys are an error, so a typo doesn't go unnoticed.

## Environment variables

Every key can also be set from the environment: `STYX_` followed by the key's path, with `__` between the parts. An environment variable wins over the file.

```bash
STYX_BASE_URL=https://cdn.example.com/
STYX_CDN__DEFAULT_FORK=wizards
STYX_FORKS__WIZARDS__UPDATE_TOKEN=...
STYX_LOGGING__LOKI__ENDPOINT=http://loki:3100
```

This is handy for keeping tokens out of the file. When the config file doesn't exist, styx starts from the environment alone.

## Applying changes

Styx reads its config once, at start. Restart it after changing the file.
