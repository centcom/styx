# CLI

```text
styx [--config <path>] [command]
```

`--config`, `-c` is the config file, `styx.toml` by default, or `STYX_CONFIG`. Without a command, styx runs `serve`.

| Command | What it does |
|---|---|
| `serve` | Runs the CDN. |
| `import [--content-db <path>] [--manifest-db <path>]` | Imports Robust.Cdn's databases. See [Moving from Robust.Cdn](../getting-started/migrating.md). |
| `convert-config <appsettings.json> [-o <styx.toml>]` | Converts Robust.Cdn's config. Prints to stdout without `-o`. Doesn't read `--config`. |
| `ingest [fork]` | Ingests versions found on disk, for one fork or all of them, and prints how many were new. Stop the server first, or use `control/update` instead. |
| `gc [--dry-run]` | Deletes unused content, blobs and stray files. Stop the server first. See [Pruning and cleanup](../operating/cleanup.md). |
| `verify` | Rehashes every blob and fails if any is corrupted. |

`styx --help` and `styx <command> --help` print the same, and `styx --version` the version.
