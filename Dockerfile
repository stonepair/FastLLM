# syntax=docker/dockerfile:1
#
# The gateway with its web UI embedded, on a distroless base: no shell,
# no package manager, runs as an unprivileged user.
#
#   docker build -t fastllm .
#   make docker PLATFORM=linux/arm64 IMAGE=fastllm:arm64
#   make docker-multi
#
# For a single gateway with SQLite, follow the quick start in README.md.
# Mount a volume at /data to persist the database and its master key.
# For configuration, see the FASTLLM_* variables in crates/server/src/config.rs.

FROM --platform=$BUILDPLATFORM node:24-bookworm-slim@sha256:57701ab7c5e907b8a28c043c4ae5dad66156fc2016bc05602f07d688cf2c0202 AS web
ARG BUILDARCH
WORKDIR /src/web
RUN corepack enable && corepack prepare pnpm@10.28.0 --activate
COPY web/package.json web/pnpm-lock.yaml web/pnpm-workspace.yaml ./
RUN --mount=type=cache,id=fastllm-pnpm-${BUILDARCH},target=/root/.local/share/pnpm/store \
    pnpm install --frozen-lockfile
COPY web/ ./
RUN pnpm build

FROM --platform=$BUILDPLATFORM rust:1.100-slim-bookworm@sha256:47145dcd375f5f2a29b245a79009b5a341c6001cf42e9bff5f5e5ab9f4abf16a AS build
ARG BUILDARCH
ARG TARGETOS
ARG TARGETARCH
# Build native dependencies with the same C toolchain as the Rust target.
RUN set -eu; \
    case "$TARGETOS/$TARGETARCH" in \
      linux/amd64) arch=x86_64; cross_package=g++-x86-64-linux-gnu ;; \
      linux/arm64) arch=aarch64; cross_package=g++-aarch64-linux-gnu ;; \
      *) echo "Unsupported image platform: $TARGETOS/$TARGETARCH" >&2; exit 1 ;; \
    esac; \
    set -- cmake g++; \
    if [ "$BUILDARCH" != "$TARGETARCH" ]; then set -- "$@" "$cross_package"; fi; \
    apt-get update; \
    apt-get install -y --no-install-recommends "$@"; \
    rm -rf /var/lib/apt/lists/*; \
    target="$arch-unknown-linux-gnu"; \
    rustup target add "$target"; \
    printf '%s\n' "$target" > /rust-target; \
    printf '[target.%s]\nlinker = "%s-linux-gnu-gcc"\n' "$target" "$arch" > "$CARGO_HOME/config.toml"
WORKDIR /src
COPY . .
COPY --from=web /src/web/dist web/dist
# Each target extracts registry crates independently during concurrent builds.
RUN --mount=type=cache,id=fastllm-cargo-registry-${BUILDARCH}-${TARGETARCH},target=/usr/local/cargo/registry \
    --mount=type=cache,id=fastllm-cargo-target-${BUILDARCH}-${TARGETARCH},target=/src/target \
    target="$(cat /rust-target)" \
    && cargo build --release --locked -p fastllm --target "$target" \
    && cp "target/$target/release/fastllm" /fastllm \
    && mkdir /data

FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
COPY --from=build /fastllm /usr/local/bin/fastllm
COPY --from=build --chown=nonroot:nonroot /data /data
ENV FASTLLM_LISTEN=0.0.0.0:8080 \
    FASTLLM_DATA_DIR=/data
VOLUME /data
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/usr/local/bin/fastllm"]
CMD ["serve"]
