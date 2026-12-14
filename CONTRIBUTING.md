# Contributing to styx

Thanks for wanting to help. Bugs and questions go to the [issues](https://github.com/centcom/styx/issues). For anything bigger than a small fix, open an issue first so we can agree on the shape before you write the code.

## Building

```bash
cargo build
```

No database is needed to build. Queries are written with `sqlx::query` and checked by the tests, not by the `query!` macros, which would need a database or a cache of one to compile.

To try a change for real, copy `styx.example.toml` to `styx.toml` and run `cargo run -- serve`, or `docker compose up -d --build` to get Prometheus, Loki and Grafana too. `scripts/publish.py --fake --verify` publishes a tiny build and checks every way of downloading it.

## Before you open a pull request

CI runs these, so run them first:

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
```

A fix comes with a test that fails without it. Most behaviour is tested end to end in `tests/api.rs`, through the router, with helpers for publishing and downloading in `tests/common/`.

If a change touches ingest or downloads, run the benchmarks before and after (`cargo bench`), and mention it in the pull request if the numbers move.

## Things that are easy to miss

- **Robust.Cdn compatibility is the point.** Launchers, watchdogs and publish workflows talk to styx as if it were Robust.Cdn: the routes, headers, JSON field names, status codes, `build.json`, the manifest format and its blake2b hashes have to stay exactly as Robust.Cdn has them. Don't "fix" them; add next to them.
- **Migrations only add.** Never edit a migration that has been released. Add a new one, and prefer what an older styx can live with: a new table, index or a column that is nullable or has a default. [RELEASING.md](RELEASING.md) lists what counts as breaking.
- **Downloads in flight.** A blob file can be read by a download that started before it was recompressed or collected. That's why recompression writes a new variant and deletes the old one an hour later. Keep it that way for anything that replaces or deletes files.
- **The book is tested too.** Its complete config examples have to parse (`tests/docs.rs`). A new config key, route or metric usually means a docs change in the same pull request.

## Where things are

| Path | What it does |
|---|---|
| `src/config.rs` | `styx.toml`, env overrides and validation |
| `src/blob.rs`, `src/db.rs` | Blobs on disk, the SQLite database |
| `src/ingest.rs` | Turning a client zip into a content version |
| `src/download.rs`, `src/versions.rs` | Serving content downloads, the per-version index cache |
| `src/publish.rs`, `src/manifest.rs` | Publishing builds, the fork manifest |
| `src/jobs.rs`, `src/background.rs` | Ingest triggers, pruning, gc, watchdog notifications; recompression and stream packs |
| `src/api/` | The HTTP API |
| `src/import.rs`, `src/convert.rs` | Migrating from Robust.Cdn |
| `docs/` | The book (mdBook) and its translations |

## Documentation

The book in `docs/src/` is written for people running a CDN, in English. Preview it with:

```bash
mdbook serve docs
```

A change that operators would notice, like a new key, command, route or behaviour, belongs in the book in the same pull request.

The Russian translation lives in `docs/po/ru.po`. You don't have to update it with your change: a paragraph without a current translation shows in English until someone translates it. If you do want to, or want to improve the translation, [docs/po/README.md](docs/po/README.md) explains how.

## Commits and pull requests

- Everything in the repository is in English, except the translation of the book.
- Commit messages start with a type: `feat:`, `fix:`, `docs:`, `chore:`, `test:`, `refactor:`, optionally with a scope like `fix(import):`. Say what changed and why in the body.
- Comments only where the code can't say it itself: a non-obvious why, a protocol quirk, a trap. No doc comment on every function.
- Pull requests are squash-merged, so their title becomes the commit on master. Keep one pull request about one thing. Maintainers label them for the release notes, see [RELEASING.md](RELEASING.md).
