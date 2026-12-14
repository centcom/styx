# Moving from Robust.Cdn

Styx can take over a running Robust.Cdn with its builds and content. Nothing has to change on the side of launchers, game servers, watchdogs or CI.

## 1. Convert the config

```bash
styx convert-config appsettings.json -o styx.toml
```

This carries over `BaseUrl`, `PathBase`, every fork with its token, private users, watchdogs to notify and prune settings, the `Cdn` section, and `Manifest.FileDiskPath` as `storage.builds`. Comments in the JSON are fine. Check the result and fill in what styx has on top, such as `[metrics]` and `[logging]`.

Settings passed to the C# image as environment variables (`Manifest__Forks__...`) aren't in `appsettings.json`, so they aren't converted. Move them into `styx.toml`, or into `STYX_*` variables, see [Configuration](../configuration/overview.md#environment-variables).

## 2. Point styx at the builds

The builds directory has the same layout in both: `<fork>/<version>/<files>`. Set `storage.builds` to the old `Manifest.FileDiskPath`, or copy its contents into the new path. The converter already did the first.

## 3. Import the databases

Stop Robust.Cdn first, so its databases don't change under the import, then:

```bash
styx -c styx.toml import --content-db content.db --manifest-db manifest.db
```

The content database is copied into blobs on disk, the manifest database into styx's database. A fork that isn't in `styx.toml` is imported too, but styx serves it only once you add it there. Either flag can be passed alone. Running the import again skips what's already there.

The source databases can be on a read-only mount. If one has an unmerged `-wal` file next to it, styx copies both next to its own database and reads the copy.

After the import styx checks that every imported build file exists under `storage.builds` and logs the ones that don't.

## 4. Check and start

```bash
styx -c styx.toml verify
styx -c styx.toml serve
```

`verify` rehashes every blob and fails if any is corrupted. Then start styx where Robust.Cdn was, on the same port and behind the same proxy. Old client versions are now served by styx and new ones get published to it.
