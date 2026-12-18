# syntax=docker/dockerfile:1

FROM node:22-bookworm-slim AS frontend
WORKDIR /build/frontend
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci
COPY frontend/ ./
RUN npm run build

FROM rust:1-bookworm AS builder
WORKDIR /build
ARG OSU_GIT_COMMIT=docker
ENV OSU_GIT_COMMIT=${OSU_GIT_COMMIT}
COPY Cargo.toml Cargo.lock ./
COPY crates/ ./crates/
COPY --from=frontend /build/frontend/dist ./frontend/dist
RUN cargo build --release --locked

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --home-dir /app --shell /usr/sbin/nologin osu \
    && mkdir -p /app/data \
    && chown -R osu:osu /app
WORKDIR /app
ENV OSU_HOST=0.0.0.0 OSU_DATA_DIR=/app/data
COPY --from=builder /build/target/release/osu-aio-server /usr/local/bin/osu-aio-server
COPY config.example.toml /app/config.example.toml
EXPOSE 8080
VOLUME ["/app/data"]
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/api/health || exit 1
STOPSIGNAL SIGTERM
USER osu
ENTRYPOINT ["/usr/local/bin/osu-aio-server"]
