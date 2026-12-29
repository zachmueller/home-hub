# syntax=docker/dockerfile:1
#
# The router image. It also carries the `migrate` and `history-import`
# tools, so the Pi's one-offs (`docker compose run --rm migrate`) need no
# second image.
#
# Build it from the repo root, for the Pi's architecture:
#
#   docker buildx build --platform linux/arm64 -f router/Dockerfile -t home-hub/router .
#
# or with `make image`. Apple silicon builds linux/arm64 natively.

FROM rust:1.91-bookworm AS build
WORKDIR /src
# The whole workspace: Cargo needs every member's manifest to be present.
# .dockerignore keeps the build output, secrets and local data out.
COPY . .
# rust-toolchain.toml asks for whatever `stable` is today. Use the toolchain
# this image pins instead, so the build doesn't download another.
RUN rm rust-toolchain.toml
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p router -p migrate -p history-import \
 && cp target/release/router target/release/migrate target/release/history-import /usr/local/bin/

FROM debian:bookworm-slim
# TLS is rustls, compiled in, so the base image needs no OpenSSL and no CA
# bundle: the router trusts only the hub's CA, mounted from the data folder.
RUN useradd --system --no-create-home --uid 10001 router
COPY --from=build /usr/local/bin/router /usr/local/bin/migrate /usr/local/bin/history-import /usr/local/bin/
USER router
# Stop on SIGTERM, which the router answers by flushing its buffer.
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/router"]
