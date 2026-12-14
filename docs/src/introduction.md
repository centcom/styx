# Introduction

<p align="center"><img src="images/wordmark.svg" alt="styx" width="420"></p>

Styx is a content CDN and build manifest server for [Space Station 14](https://spacestation14.com). It does the job of [Robust.Cdn](https://github.com/space-wizards/Robust.Cdn): your CI publishes builds to it, game servers and watchdogs fetch server builds from its manifest, and launchers download the client content from it.

It is a drop-in replacement. The HTTP API, the build directory layout, `build.json` and the manifest hashes are the same, so launchers, watchdogs ([SS14.Watchdog](https://github.com/space-wizards/SS14.Watchdog) or [cerberus](https://github.com/centcom/cerberus)) and existing publish workflows keep working without changes. Its own settings live in `styx.toml` rather than `appsettings.json`, and `styx convert-config` writes one from the other.

## Why styx and not Robust.Cdn?

- **It's fast.** A published version is downloadable in under a second instead of half a minute, and full client downloads go out about ten times faster. [Benchmarks](appendix/benchmarks.md) has the numbers.
- **Blobs live on disk.** Robust.Cdn keeps every file of every client version inside SQLite. Styx keeps them as files and only the metadata in its database, which stays small.
- **It doesn't fall over under load.** Robust.Cdn answers some manifest requests with a 500 when many launchers ask at once. Styx doesn't.
- **Bugs are fixed.** Path traversal through publish, empty update tokens, pruning that deleted the latest build and a few more. [Differences from Robust.Cdn](appendix/robust-cdn.md) lists them.
- **Metrics and logs.** Prometheus metrics, logs to Loki, and a Grafana dashboard ready to use.

Stay with Robust.Cdn if you need Windows, or the CDN the Space Wizards maintain and document.

## How this book is organised

[Getting started](getting-started/docker.md) gets styx running, with Docker or without, and moves an existing Robust.Cdn over.

[Running styx](configuration/overview.md) covers the config file, publishing builds, how downloads are served and how old builds are cleaned up.

[Keeping an eye on it](monitoring/logging.md) is about logs, metrics and the dashboard.

The [reference](reference/cli.md) lists every command, HTTP route and config key.

## Getting help

Styx lives at [github.com/centcom/styx](https://github.com/centcom/styx). Report bugs and ask questions in its issues. Every page here has an edit button in the top right if something is wrong or unclear.

Want to help with the code or the translation? [CONTRIBUTING.md](https://github.com/centcom/styx/blob/master/CONTRIBUTING.md) has what you need to get started.
