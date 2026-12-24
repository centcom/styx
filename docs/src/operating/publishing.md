# Publishing builds

Styx accepts builds the same ways Robust.Cdn does, so the publish step of your CI doesn't change. Every publish request needs `Authorization: Bearer <token>` with the fork's `update_token` or a GitHub Actions OIDC token (see [Forks](../configuration/forks.md#publishing)), and `base_url` has to be set.

## Uploading the files

This is what the standard SS14 publish workflow does:

1. `POST /fork/<fork>/publish/start` with the version and its metadata as JSON:

   ```json
   {
     "version": "1.2.3",
     "engineVersion": "250.0.0",
     "sourceUrl": "https://github.com/you/your-fork",
     "sourceCommitId": "...",
     "sourceBranchName": "master"
   }
   ```

   The `engineSource...` fields are optional too, and the PascalCase names Robust.Cdn accepts work as well.

2. `POST /fork/<fork>/publish/file` once per zip, with the file as the body and its name and version in the `Robust-Cdn-Publish-File` and `Robust-Cdn-Publish-Version` headers. Uploading the same file twice is a `409`. An upload that breaks off leaves nothing behind, so it can simply be retried.

3. `POST /fork/<fork>/publish/finish` with `{"version": "1.2.3"}`.

A publish that isn't finished within `publish.in_progress_timeout_minutes` (60) is deleted. A single file can be up to `publish.max_file_size_mb` (2048) MiB.

## From GitHub Actions with OIDC

For a fork with `github_oidc`, the publish job gets its token from GitHub right before publishing. The job needs the `id-token: write` permission; setting `permissions` replaces the defaults, so list what the job already uses too:

```yaml
permissions:
  contents: read
  id-token: write
```

Then add a step right before the publish step and hand its output to the publish script instead of the secret:

```yaml
- name: Get a styx token
  id: styx
  env:
    AUDIENCE: https://cdn.example.com/fork/wizards
  run: |
    t=$(curl -sSf -H "Authorization: bearer $ACTIONS_ID_TOKEN_REQUEST_TOKEN" \
      "$ACTIONS_ID_TOKEN_REQUEST_URL&audience=$(jq -rn --arg a "$AUDIENCE" '$a|@uri')" | jq -er .value)
    echo "::add-mask::$t"
    echo "token=$t" >> "$GITHUB_OUTPUT"

- name: Publish version
  run: Tools/publish_multi_request.py
  env:
    PUBLISH_TOKEN: ${{ steps.styx.outputs.token }}
```

`AUDIENCE` is the fork's `audience`, by default `<base_url>fork/<fork>`. The token goes only to the step that uses it, not to every step after it.

A GitHub token lives for about five minutes, which a publish with big files can outlast. `publish/file` and `publish/finish` still take the token once it has expired, but only from the run that started the publish (the same `run_id` and `run_attempt`) and only within `publish.in_progress_timeout_minutes`. A token from any other run is refused for a publish it didn't start, even a fresh one, and so is the `update_token`. The other way round, a publish started with the `update_token` goes on with the `update_token` only, so the recorded publisher is the one that sent every file.

Every publish records who made it: the run, commit, branch, workflow and actor for OIDC, or just that it was the update token. It's in the log line `publish succeeded` and in the database, in `fork_version.publisher`.

When styx turns a token down, the answer says which claim didn't match, for example `OIDC: ref refs/heads/dev is not allowed`, and it shows up in `styx_publish_auth_failures_total`. A `503` means styx couldn't get GitHub's signing keys, not that the token was wrong.

## One-shot publish

`POST /fork/<fork>/publish` with the same JSON plus `"archive": "<url>"` makes styx download a zip of the build artifacts from that URL, for example a GitHub Actions artifact, and publish what's in it.

## What happens on finish

Styx checks that there's a client zip, adds a `build.json` to each server zip with the download URLs and hashes of this version, records the SHA-256 of every zip, and ingests the client zip into content. The version shows up in the fork manifest once its content is ingested, which with fast ingest takes about a second.

## Ingesting from disk

Client content can also be put in place by hand, the way Robust.Cdn's `control/update` works: create `storage.builds/<fork>/<version>/` with the client zip in it, then `POST /fork/<fork>/control/update` with the update token. Styx also looks for such versions on start. `styx ingest <fork>` does the same from the command line, but only while the server is stopped: a running server wouldn't notice what it changed.

This makes the version's content downloadable for launchers. It doesn't add a build to the fork manifest: only a publish does that.

## Testing a publish

`scripts/publish.py` publishes to any Robust.Cdn or styx and can check the result. It needs Python 3 with `requests` and `zstandard`; `uv run scripts/publish.py` fetches them by itself.

```bash
scripts/publish.py --fake --verify
scripts/publish.py SS14.Client.zip SS14.Server_linux-x64.zip -v 1.2.3 --verify
scripts/publish.py -v 1.2.3 --verify
```

`--fake` generates a tiny client and server, `--verify` waits for the version to show up, then downloads everything back in every mode and checks the hashes and `build.json`. With nothing to publish, `--verify` only checks a version that is already there. It reads `CDN_URL`, `CDN_FORK` and `CDN_TOKEN`; `--help` lists the rest.
