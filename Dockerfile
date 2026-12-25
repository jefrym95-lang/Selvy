FROM rust:1-slim-bookworm AS builder

WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev ca-certificates && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml ./
COPY migrations ./migrations
COPY crates ./crates

RUN cargo build --release --bin selvy-server --bin selvy-cli

FROM debian:bookworm-slim AS runtime

RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/* \
    && useradd -m -u 10001 selvy

WORKDIR /app
COPY --from=builder /app/target/release/selvy-server /usr/local/bin/selvy-server
COPY --from=builder /app/target/release/selvy-cli /usr/local/bin/selvy-cli

RUN mkdir -p /app/data && chown -R selvy:selvy /app
USER selvy

ENV DATABASE_URL=sqlite:///app/data/selvy.db
ENV SELVY_BIND=0.0.0.0:8080
ENV SELVY_LOG_FORMAT=json
ENV RUST_LOG=info

EXPOSE 8080
VOLUME ["/app/data"]

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -fsS http://127.0.0.1:8080/health/ready || exit 1

CMD ["selvy-server"]
