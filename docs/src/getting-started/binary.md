# Running without Docker

Styx is a single binary. Build it with Rust 1.97 or newer:

```bash
cargo build --release
sudo install target/release/styx /usr/local/bin/styx
```

Then put a config file in place and start it:

```bash
sudo mkdir -p /etc/styx
sudo cp styx.example.toml /etc/styx/styx.toml
styx -c /etc/styx/styx.toml serve
```

Paths in `[storage]` are relative to the working directory. Styx creates the database and the directories on start.

## systemd

`deploy/styx.service` is a unit for running styx as a service. It expects a `styx` user and keeps the data in `/var/lib/styx`:

```bash
sudo useradd --system --home-dir /var/lib/styx --shell /usr/sbin/nologin styx
sudo mkdir -p /var/lib/styx && sudo chown styx:styx /var/lib/styx
sudo cp deploy/styx.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now styx
```

The unit uses `Type=notify`: styx tells systemd it's ready once it listens, so units ordered after it start when the CDN can actually answer. The filesystem is read-only to styx except `/var/lib/styx`; if your `[storage]` paths are elsewhere, add them to `ReadWritePaths`.

## Behind a proxy

Put styx behind a reverse proxy such as nginx or Caddy, the same as Robust.Cdn. The proxy terminates TLS and deals with slow clients. Styx itself closes a connection that hasn't sent a complete request head within 130 seconds, which also ends keep-alive connections idle for that long. That is Robust.Cdn's keep-alive timeout, so a proxy set up for Robust.Cdn works as it is; if the proxy keeps idle connections to styx, keep its idle timeout shorter than that.
