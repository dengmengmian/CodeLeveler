# CodeLeveler Server container image (single-instance runtime).
#
# The runtime image packages the existing `leveler` main binary built with the
# official release profile from committed source. Stage that binary as
# `leveler` beside this Dockerfile before building:
#
#   cargo build --release --locked --target x86_64-unknown-linux-gnu -p leveler-cli
#   cp target/x86_64-unknown-linux-gnu/release/leveler leveler
#   docker build \
#     --build-arg LEVELER_VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)" \
#     --build-arg LEVELER_COMMIT="$(git rev-parse HEAD)" \
#     -t codeleveler-server:local .
#
# See docs/DEPLOYMENT.md for the full build, secret, volume and multi-instance
# contract. Never add config.toml, token files, provider keys or host mounts to
# the image: configuration lives in the `/data` volume and secrets are supplied
# at run time.
ARG BASE_IMAGE=ubuntu:24.04
FROM ${BASE_IMAGE}

ARG LEVELER_VERSION=unknown
ARG LEVELER_COMMIT=unknown

RUN set -eu; \
    if [ -z "${LEVELER_VERSION}" ] || [ "${LEVELER_VERSION}" = "unknown" ]; then \
        echo "LEVELER_VERSION build arg is required" >&2; exit 1; \
    fi; \
    if [ "${#LEVELER_COMMIT}" -ne 40 ]; then \
        echo "LEVELER_COMMIT must be a full lowercase 40-hex git commit" >&2; exit 1; \
    fi; \
    case "${LEVELER_COMMIT}" in \
        *[!0-9a-f]*) \
            echo "LEVELER_COMMIT must be a full lowercase 40-hex git commit" >&2; exit 1; \
            ;; \
    esac

LABEL org.opencontainers.image.title="CodeLeveler Server" \
      org.opencontainers.image.description="Single-instance CodeLeveler HTTP/SSE server" \
      org.opencontainers.image.version="${LEVELER_VERSION}" \
      org.opencontainers.image.revision="${LEVELER_COMMIT}" \
      org.opencontainers.image.source="https://github.com/dengmengmian/CodeLeveler" \
      org.opencontainers.image.licenses="Apache-2.0"

ENV DEBIAN_FRONTEND=noninteractive \
    HOME=/home/leveler \
    LEVELER_HOME=/data \
    TMPDIR=/tmp \
    SHELL=/bin/bash

# Runtime dependencies: git and a shell for the coding tools, bubblewrap for
# the Linux write/network/read confinement used by Restricted and Auto modes,
# curl for the liveness probe and tini as PID 1. The Go/Rust/Node/Python
# toolchains and browsers are deliberately not baked into the base image.
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        bash \
        bubblewrap \
        ca-certificates \
        curl \
        git \
        procps \
        tini \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 leveler \
    && useradd --system --uid 10001 --gid leveler \
        --home-dir /home/leveler --create-home --shell /bin/bash leveler \
    && install -d -o 10001 -g 10001 -m 0700 /data /data/secrets /data/configs /workspace /home/leveler

# The release binary is staged at the build context root as `leveler`.
COPY leveler /usr/local/bin/leveler
RUN chmod 0755 /usr/local/bin/leveler

USER 10001:10001
WORKDIR /workspace
EXPOSE 8080
VOLUME ["/data", "/workspace"]

STOPSIGNAL SIGTERM
HEALTHCHECK --interval=15s --timeout=3s --start-period=30s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/healthz >/dev/null || exit 1

ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/leveler", "server"]
CMD ["--repo", "/workspace", \
     "--config-dir", "/data/configs", \
     "--listen", "0.0.0.0:8080", \
     "--token-file", "/data/secrets/server-tokens.json"]