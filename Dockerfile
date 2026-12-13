# syntax=docker/dockerfile:1
#
# The gateway with its web UI embedded, on a distroless base: no shell,
# no package manager, runs as an unprivileged user.
#
#   docker build -t fastllm .
#   make docker PLATFORM=linux/arm64 IMAGE=fastllm:arm64
#   make docker-multi
#
# The database and its master key are kept in /data; mount a volume
# there. The relay serves API keys only, each billed to an account, so
# make one first with the same image:
#
#   docker run --rm -v fastllm-data:/data fastllm group create default
#   docker run --rm -v fastllm-data:/data fastllm token create app --group default
#   docker run -d -p 8080:8080 -v fastllm-data:/data fastllm
#
# Then open the console to create the first administrator. Configure with
# the FASTLLM_* variables (crates/server/src/config.rs).

ARG RUST_VERSION=1.100
ARG NODE_VERSION=24

FROM --platform=$BUILDPLATFORM node:${NODE_VERSION}-bookworm-slim AS web
ARG BUILDARCH
WORKDIR /src/web
RUN corepack enable && corepack prepare pnpm@10.28.0 --activate
COPY web/package.json web/pnpm-lock.yaml web/pnpm-workspace.yaml ./
RUN --mount=type=cache,id=fastllm-pnpm-${BUILDARCH},target=/root/.local/share/pnpm/store \
    pnpm install --frozen-lockfile
COPY web/ ./
RUN pnpm build

FROM --platform=$BUILDPLATFORM rust:${RUST_VERSION}-slim-bookworm AS build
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
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=fastllm-cargo-target-${BUILDARCH}-${TARGETARCH},target=/src/target \
    target="$(cat /rust-target)" \
    && cargo build --release --locked -p fastllm --target "$target" \
    && cp "target/$target/release/fastllm" /fastllm \
    && mkdir /data

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /fastllm /usr/local/bin/fastllm
COPY --from=build --chown=nonroot:nonroot /data /data
ENV FASTLLM_LISTEN=0.0.0.0:8080 \
    FASTLLM_DATA_DIR=/data
VOLUME /data
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/usr/local/bin/fastllm"]
CMD ["serve"]
