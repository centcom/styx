# Releasing

## What counts as breaking

Anything that can stop a working setup from working after an upgrade:

- config: a key removed, renamed or with a changed meaning or default
- the HTTP API: a route, header, request body or response field removed or
  changed (adding is fine). Most of it is Robust.Cdn's protocol, which must
  not change at all
- CLI: a command or flag removed or renamed, or output that scripts parse
- metrics: a metric or label renamed or removed (it breaks dashboards)
- storage: a migration that isn't purely additive (see below), any edit to
  a migration that has been released, or a different layout of the blob,
  build or pack directories

Prefer a design that keeps the old behaviour next to the new one. Until
1.0, a breaking change bumps the minor version; label its PR `breaking` and
put the upgrade steps in the release notes.

## Migrations

styx skips applied migrations it doesn't know, so an older version keeps
running on a database a newer one has migrated, as long as the newer
migrations only add things. Within a major version a migration may only:

- `CREATE TABLE` or `CREATE INDEX` (not `UNIQUE`: it can reject rows an
  older version inserts)
- `ALTER TABLE … ADD COLUMN`, nullable or with a `DEFAULT`

Anything else (drop, rename, unique constraint, rewriting data) is
breaking. Never edit a migration that has been released: add a new one.

## While merging

Label each PR: `breaking`, `enhancement` or `bug`. The label decides the
section it lands in in the release notes; anything else goes under "Other
changes", and `skip-changelog` leaves it out.

## Cutting a release

1. Pick the version from what was merged since the last release. From 1.0:
   any `breaking` → major, any `enhancement` → minor, otherwise patch.
   Before 1.0: any `breaking` or `enhancement` → minor, otherwise patch.
2. Bump `version` in `Cargo.toml`, run `cargo check` so `Cargo.lock`
   follows, and merge that to master.
3. Tag the merged commit and push the tag:

   ```bash
   git tag -s v0.2.0 -m v0.2.0
   git push origin v0.2.0
   ```

The publish workflow checks the tag against `Cargo.toml`, pushes the image
tags (`0.2.0`, `0.2`, `latest`; from 1.0 on also the bare major, like `1`)
and creates the GitHub release with notes grouped by label. Edit the
release afterwards to add upgrade steps for a breaking change.

For a release candidate, tag `v0.2.0-rc.1` with `Cargo.toml` at
`0.2.0-rc.1`. That publishes only `:0.2.0-rc.1` and marks the release as a
pre-release, so nobody on `:latest` gets it.

Every push to master also publishes `:edge`, and `:sha-<commit>` for that
exact commit.
