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

A build from styx ends up running on your game servers, so whoever can publish to a fork can run code there. CI proves it may publish with `Authorization: Bearer <token>`, where the token is one of:

- a GitHub Actions OIDC token, with `github_oidc` set. This is the way to go when your builds come from GitHub Actions.
- `update_token`, a fixed secret shared with your CI.

A fork with neither accepts no publishes. With both, either one works, which is how a fork moves over to OIDC.

### GitHub Actions OIDC

The publish job asks GitHub for a token that lives for a few minutes, is signed by GitHub and is made out to this fork. Styx checks the signature against GitHub's public keys and the claims against `github_oidc`. Nothing secret is stored anywhere, so there is nothing to leak or to rotate.

```toml
base_url = "https://cdn.example.com/"

[forks.wizards.github_oidc]
repository_id = 74
repository_owner_id = 9
workflow = ".github/workflows/publish.yml"
refs = ["refs/heads/master"]
environment = "publish"
```

- `repository_id` and `repository_owner_id` are the repository and its owner, by id: `gh api repos/OWNER/REPO --jq '.id, .owner.id'`. Not by name, because a name can change hands: a repository that was renamed or deleted, or an account someone registered under the old name, has a different id.
- `workflow` is the only workflow file that may publish. Without it any workflow running on the branch could, including a `pull_request_target` one, which runs on the base branch for pull requests from anyone.
- `refs` are the branches it may publish from, as `refs/heads/<name>`. Tags aren't accepted.
- `environment`, optional: the job has to run in this [environment](https://docs.github.com/en/actions/deployment/targeting-different-environments/using-environments-for-deployment). Its protection rules in GitHub, like required reviewers or allowed branches, then apply to publishing too. GitHub has no environments for private repositories on the free plan; leave the key out there.
- `events`, optional, `["push", "workflow_dispatch", "schedule"]` by default: the `event_name`s allowed to publish. Events like `pull_request_target`, `workflow_run` and `issue_comment` run on your branch too, but anyone can set them off, so they publish only when listed here.
- `require_version_is_sha`, optional, `false` by default: the version has to be the commit SHA the run builds. A token that leaks then can't publish anything but the version its run publishes anyway.
- `audience`, optional: what the token has to be made out to. By default `<base_url>fork/<name>`, so a token for one fork, or for another styx, doesn't work here.

[Publishing builds](../operating/publishing.md#from-github-actions-with-oidc) shows the workflow step that gets the token.

To move a fork over, add `github_oidc` next to its `update_token`, change the workflow, and once a publish has gone through with OIDC (its log line has a `run_id`), remove `update_token` here and the secret in GitHub.

### Update token

`update_token` is a secret your CI sends as it is. A fork with an empty one accepts no publishes with it.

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
