# Logging

```toml
[logging]
level = "info"

[logging.overrides]
styx = "debug"

[logging.console]
enabled = true
ansi = true
format = "full"

[logging.loki]
endpoint = "http://loki:3100"
labels = { service = "styx" }
```

- `level` is the default level: `error`, `warn`, `info`, `debug` or `trace`.
- `overrides` sets the level per target, for example `styx = "debug"` for styx's own messages while libraries stay at `info`.
- `[logging.console]` logs to stdout. `format` is `full`, `compact`, `pretty` or `json`; `ansi` turns colours on or off.
- `[logging.loki]` also sends logs to [Loki](https://grafana.com/oss/loki/), with `labels` on every stream. Remove the table, or set `enabled = false` in it, to turn it off.

The compose file sets the Loki endpoint through the environment, so logs reach the Loki next to styx without changes to `styx.toml`.

Commands other than `serve` log to the console only.
