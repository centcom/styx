FROM rust:1.97-bookworm AS builder
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked && cp target/release/styx /styx

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --home-dir /data --shell /usr/sbin/nologin styx \
    && mkdir -p /data && chown styx:styx /data
COPY --from=builder /styx /usr/local/bin/styx
COPY styx.example.toml /etc/styx/styx.toml

USER styx
WORKDIR /data
VOLUME /data
EXPOSE 8080

ENV STYX_CONFIG=/etc/styx/styx.toml \
    STYX_STORAGE__DATABASE=/data/styx.db \
    STYX_STORAGE__BLOBS=/data/blobs \
    STYX_STORAGE__BUILDS=/data/builds \
    STYX_STORAGE__PACKS=/data/packs

HEALTHCHECK --interval=10s --timeout=3s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/health || exit 1

STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/styx"]
CMD ["serve"]
