# syntax=docker/dockerfile:1
FROM node:20-alpine AS frontend
WORKDIR /app/client
COPY client/package.json client/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY client/ ./
RUN npm run build

FROM rust:1-bookworm AS rust-build
WORKDIR /app/server-rs
COPY server-rs/Cargo.toml server-rs/Cargo.lock ./
RUN mkdir -p src && echo 'fn main() {}' > src/main.rs && cargo build --release
RUN rm -rf src
COPY server-rs/src ./src
RUN touch src/main.rs && cargo build --release

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home portal
WORKDIR /app
COPY --from=rust-build /app/server-rs/target/release/xui-portal /usr/local/bin/xui-portal
COPY --from=frontend --chown=portal:portal /app/client/dist ./client/dist
ENV PORT=3000 CLIENT_DIST=/app/client/dist
USER portal
EXPOSE 3000
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD ["/usr/local/bin/xui-portal", "--healthcheck"]
ENTRYPOINT ["/usr/local/bin/xui-portal"]
