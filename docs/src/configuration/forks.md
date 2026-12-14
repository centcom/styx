# Forks

Each `[forks.<name>]` table is one fork: a separate stream of builds with its own manifest at `/fork/<name>/manifest`. The name is what goes into URLs and `build.json`. It may contain ASCII letters, digits, `_`, `-` and `.`, but can't start with a `.`. Version names follow the same rule.

```toml
[forks.wizards]
update_token = "replace-with: openssl rand -hex 32"
display_name = "Wizard's Den"
prune_builds_days = 90
prune_keep_latest = 1
```

## Publishing

`update_token` is what your CI sends as `Authorization: Bearer <token>` to publish. A fork without one, or with an empty one, accepts no publishes.

Styx tells the client zip from the server zips by name. `client_zip_name` is the client's name without `.zip` (`SS14.Client` by default), and `server_zip_name` is the prefix of the server zips (`SS14.Server_`), followed by the platform: `SS14.Server_linux-x64.zip`. Other files aren't part of the build.

[Publishing builds](../operating/publishing.md) has the details.

## Private forks

```toml
[forks.secret]
update_token = "..."
private = true
private_users = { alice = "a-password", ci = "another-password" }
```

The manifest, the build files and the builds page of a private fork ask for HTTP basic auth with one of `private_users`. Client content isn't protected, the same as in Robust.Cdn: a launcher downloads it by version, and the version names come from the protected manifest.

## Notifying watchdogs

Styx can tell watchdogs that a new build is out, so they update without waiting for their next check:

```toml
[[forks.wizards.notify_watchdogs]]
watchdog_url = "http://watchdog:5000/"
instance = "main"
api_token = "the-instance-api-token"
```

Once a new version is ready to download, styx sends `POST <watchdog_url>/instances/<instance>/update` with basic auth `instance:api_token`, which is what SS14.Watchdog and cerberus expect. A failed notification is retried twice, after 2 and 10 seconds, and then logged and counted in `styx_watchdog_notify_total`.

## Old builds

`prune_builds_days` and `prune_keep_latest` say how long builds stay; `prune_content` also removes old client content. See [Pruning and cleanup](../operating/cleanup.md).

## The builds page

`/fork/<name>` is an HTML page with the latest builds and their server downloads. `display_name` is its title, and `builds_page_link` with `builds_page_link_text` add a link to it, for example to your changelog.
