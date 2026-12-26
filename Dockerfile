# syntax=docker/dockerfile:1

# ---- build stage ----
FROM rust:1.100-slim@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

# ---- runtime stage ----
FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
RUN useradd -r -u 10001 -m app && mkdir -p /data && chown app:app /data
WORKDIR /app
COPY --from=builder /src/target/release/tuya-mcp /app/tuya-mcp
# Loopback-only by default; docker-compose sets BIND_ADDR to the LAN address.
ENV BIND_ADDR=127.0.0.1:8090 \
    DB_PATH=/data/tuya.db
VOLUME ["/data"]
EXPOSE 8090
USER app
ENTRYPOINT ["/app/tuya-mcp"]
CMD ["serve"]
