# Running with Docker Compose

The repository has a `docker-compose.yml` that runs styx with Prometheus, Loki and Grafana next to it.

```bash
git clone https://github.com/centcom/styx
cd styx
cp styx.example.toml styx.toml
vim styx.toml            # base_url, your forks and their update tokens
docker compose up -d --build
```

That gives you:

- styx on port 8080, the same port as the Robust.Cdn image, so it can sit behind your existing reverse proxy unchanged;
- Grafana on port 3000 with the styx dashboard and its logs;
- Prometheus scraping styx's `/metrics`, and Loki collecting its logs. Neither is published on the host.

Grafana in the compose file lets anyone in as an admin without a password. That's fine on your own machine; on a server, keep port 3000 off the internet or set up a login.

## The container

The image runs styx as an unprivileged `styx` user and keeps everything in the `/data` volume: the database, the blobs, the builds and the stream packs. The compose file mounts your `styx.toml` at `/etc/styx/styx.toml`.

The storage paths are set by environment variables in the image, so the `[storage]` section of your file doesn't matter inside the container. Any other key can be set the same way, see [Configuration](../configuration/overview.md#environment-variables).

The container has a health check on `/health` and stops on SIGTERM, finishing requests in flight first.

## Published images

Releases are published to `ghcr.io/centcom/styx`. To use an image instead of building one, replace `build: .` in the compose file with:

```yaml
    image: ghcr.io/centcom/styx:1
```

Each release `X.Y.Z` is tagged `:X.Y.Z`, `:X.Y`, `:X` and `:latest`. Pin `:X` to get fixes and new features but nothing that breaks a working setup, or `:X.Y` for fixes only. `:edge` follows master, for trying what's not released yet.
