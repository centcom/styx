# Pruning and cleanup

## Old builds

Once a day styx deletes builds older than the fork's `prune_builds_days` (90) from disk and from the fork manifest. The newest `prune_keep_latest` (1) builds stay however old they are, so a fork that hasn't published for a while still has something to serve. `prune_builds_days = 0` keeps everything.

## Old client content

Pruning a build leaves its client content in place, the same as Robust.Cdn, which never deletes content at all. With `prune_content = true` on a fork, the daily prune also removes content versions older than `prune_builds_days` that no build points to any more, keeping the newest `prune_keep_latest`, and then deletes the blobs nothing uses. The blobs go an hour later, so downloads that already started can finish.

## On start

When styx starts, it deletes old copies of blobs that were recompressed shortly before it stopped, and files a crash left half written.

## styx gc

`styx gc` does that content cleanup by hand:

```bash
styx -c styx.toml gc --dry-run
styx -c styx.toml gc
```

It removes old content versions of forks with `prune_content`, the blobs no version uses any more, and stray files in the blob and pack directories that the database doesn't know about, for example left over from a crash. `--dry-run` only counts them. Stop the server before running it without `--dry-run`.

## styx verify

```bash
styx -c styx.toml verify
```

reads every blob back and checks its hash. It logs the corrupted and missing ones and exits with an error if there are any. Run it after restoring a backup or moving the data to another disk.

## Backups

Everything styx has is in the four `[storage]` paths. They belong together: back them up at the same time, with styx stopped, or the database may point at files that aren't in the backup.
