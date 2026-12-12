# syntax=docker/dockerfile:1
# One image, many binaries: pulse-ingest, pulse-enricher, pulse-gateway, pulse-intel-worker,
# pulse-admin. Select the binary with the container command.

ARG RUST_IMAGE=rust:1.100.1-slim-trixie
ARG RUNTIME_IMAGE=gcr.io/distroless/cc-debian13:nonroot

FROM ${RUST_IMAGE} AS chef
RUN cargo install cargo-chef --locked --version 0.1.78
WORKDIR /app

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
ENV SQLX_OFFLINE=true
COPY --from=planner /app/recipe.json recipe.json
# Dependencies only: cached until Cargo.toml / Cargo.lock change.
RUN cargo chef cook --release --locked --recipe-path recipe.json
COPY . .
RUN cargo build --release --locked --workspace --bins \
 && mkdir -p /out \
 && cp target/release/pulse-ingest target/release/pulse-enricher target/release/pulse-gateway \
       target/release/pulse-intel-worker target/release/pulse-admin /out/

FROM ${RUNTIME_IMAGE}
LABEL org.opencontainers.image.title="pulse" \
      org.opencontainers.image.description="Pulse global intelligence, news and markets platform" \
      org.opencontainers.image.licenses="Apache-2.0"
COPY --from=builder /out/ /usr/local/bin/
COPY config /etc/pulse/config
ENV PULSE_CONFIG_DIR=/etc/pulse/config \
    PULSE_ENV=production
USER nonroot:nonroot
EXPOSE 8080 9101 9102 9103 9104
CMD ["pulse-gateway"]
