<p align="center">
  <img src="docs/src/images/wordmark.svg" alt="styx" width="480">
</p>

<p align="center">
  <a href="https://github.com/centcom/styx/releases"><img alt="Latest release" src="https://img.shields.io/github/v/release/centcom/styx?sort=semver&color=22D3EE"></a>
  <a href="https://github.com/centcom/styx/pkgs/container/styx"><img alt="Docker image" src="https://github.com/centcom/styx/actions/workflows/publish.yml/badge.svg?branch=master"></a>
  <a href="https://centcom.github.io/styx/"><img alt="Documentation" src="https://img.shields.io/badge/docs-read%20the%20book-22D3EE"></a>
  <a href="https://github.com/centcom/styx/actions/workflows/audit.yml"><img alt="Security audit" src="https://github.com/centcom/styx/actions/workflows/audit.yml/badge.svg?branch=master"></a>
  <a href="LICENSE.TXT"><img alt="MIT license" src="https://img.shields.io/github/license/centcom/styx?color=22D3EE"></a>
</p>

A content CDN and build manifest server for Space Station 14.

A drop-in replacement for [Robust.Cdn](https://github.com/space-wizards/Robust.Cdn), written in Rust. Same HTTP API, same build directory layout, same `build.json`, same manifest hashes: launchers, watchdogs (SS14.Watchdog, [cerberus](https://github.com/centcom/cerberus)) and CI publish workflows work unchanged.

**[Read the documentation](https://centcom.github.io/styx/)**

## What you get

- A published version is downloadable in under a second instead of half a minute, and full client downloads go out about ten times faster. [The numbers](https://centcom.github.io/styx/appendix/benchmarks.html).
- Blobs live on disk, not inside SQLite, and one small database replaces Robust.Cdn's two.
- No 500s under load, no path traversal through publish, pruning that keeps the latest build, and the [other Robust.Cdn bugs](https://centcom.github.io/styx/appendix/robust-cdn.html) fixed.
- Moving over takes a few commands: `styx convert-config` for `appsettings.json`, `styx import` for the databases, and the builds directory stays as it is.
- Prometheus metrics, logs to Loki and a Grafana dashboard ready to use.

## Quick start

```bash
git clone https://github.com/centcom/styx
cd styx
cp styx.example.toml styx.toml
vim styx.toml            # base_url, your forks and their update tokens
docker compose up -d --build
```

That runs styx on port 8080 with Prometheus, Loki and Grafana next to it. Published images are at `ghcr.io/centcom/styx`. The [documentation](https://centcom.github.io/styx/) covers the rest: configuration, running without Docker, moving from Robust.Cdn, publishing and monitoring.

## Building

```bash
cargo build --release
```

The documentation is an [mdBook](https://rust-lang.github.io/mdBook/) in `docs/`: `mdbook serve docs` previews it.

## License

MIT.
