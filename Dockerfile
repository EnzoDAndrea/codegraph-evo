# build the reviewed vendored engine fork directly.
# the engine is compiled on the build platform: natively for its architecture, cross-compiled for the other one
# (amd64 or arm64, never under emulation).
FROM --platform=$BUILDPLATFORM rust:1.90-trixie@sha256:e227f20ec42af3ea9a3c9c1dd1b2012aa15f12279b5e9d5fb890ca1c2bb5726c AS engine-build
ARG TARGETARCH
ARG BUILDARCH
ARG CODEGRAPH_SOURCE_REVISION=489ccf1612555510f8367e3e673181f6a1275fe4
ENV CODEGRAPH_SOURCE_REVISION=${CODEGRAPH_SOURCE_REVISION}
# optional Cargo features of the server binary (e.g. extra-languages
# for the COBOL/Dart/Fortran/Perl/R/Zig validation image); empty keeps the standard build.
ARG CODEGRAPH_CARGO_FEATURES=
COPY scripts/rust-cross-env.sh /usr/local/bin/rust-cross-env.sh
RUN apt-get update && apt-get install -y --no-install-recommends \
    clang libclang-dev cmake pkg-config libssl-dev python3 binutils && \
    if [ "$TARGETARCH" != "$BUILDARCH" ]; then \
      case "$TARGETARCH" in \
        arm64) apt-get install -y --no-install-recommends gcc-aarch64-linux-gnu g++-aarch64-linux-gnu \
                 libc6-dev-arm64-cross binutils-aarch64-linux-gnu && rustup target add aarch64-unknown-linux-gnu ;; \
        amd64) apt-get install -y --no-install-recommends gcc-x86-64-linux-gnu g++-x86-64-linux-gnu \
                 libc6-dev-amd64-cross binutils-x86-64-linux-gnu && rustup target add x86_64-unknown-linux-gnu ;; \
        *) echo "unsupported target $TARGETARCH" >&2; exit 1 ;; \
      esac; \
    fi && rm -rf /var/lib/apt/lists/*
WORKDIR /engine
COPY codegraph-ai/ /engine/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=cg-engine-target-${TARGETARCH},target=/engine/target \
  . /usr/local/bin/rust-cross-env.sh && \
    cargo build --locked --release $CARGO_TARGET_ARGS -p codegraph-server --bin codegraph-server ${CODEGRAPH_CARGO_FEATURES:+--features ${CODEGRAPH_CARGO_FEATURES}} && \
    cp target/$CARGO_OUT_DIR/release/codegraph-server /engine/codegraph-server
# every vendored grammar linked must be the source tree's parser.c
COPY scripts/verify_vendored_grammars.py /tmp/verify_vendored_grammars.py
RUN python3 /tmp/verify_vendored_grammars.py /engine/codegraph-server /engine --unlinked codegraph-cobol >/dev/null
# no debug sections in the distributed executable (after the grammar check)
RUN . /usr/local/bin/rust-cross-env.sh && $STRIP --strip-debug /engine/codegraph-server
# the images carry no e-mail addresses of the authorship notices
RUN sed -i -E '/(Created|Modified) by/s/ <[^<>@ ]+@[^<>@ ]+>//' /engine/NOTICE

FROM node:22-trixie-slim AS runtime-base

ARG CODEGRAPH_VERSION=0.20.1
ARG MCP_PROXY_VERSION=6.7.18

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && apt-get upgrade -y && \
    apt-get install -y --no-install-recommends \
        bash \
        ca-certificates \
        coreutils \
        curl \
        git \
        python3 \
        tini \
        libstdc++6 \
    && rm -rf /var/lib/apt/lists/*

# --------------------------------------------------------
# CodeGraph + MCP HTTP proxy
# --------------------------------------------------------

RUN npm install -g --ignore-scripts \
      @astudioplus/codegraph-mcp@${CODEGRAPH_VERSION} \
      mcp-proxy@${MCP_PROXY_VERSION} && \
    rm -rf /tmp/node-compile-cache /root/.npm

# Replace the package engine with the tested native build for this target architecture.
COPY --from=engine-build /engine/codegraph-server /opt/codegraph/engine/codegraph-server
RUN case "$(uname -m)" in \
      x86_64) engine_arch=x64 ;; aarch64) engine_arch=arm64 ;; *) exit 1 ;; \
    esac && pkg=/usr/local/lib/node_modules/@astudioplus/codegraph-mcp/bin && \
    rm -f "$pkg"/codegraph-server-* && \
    ln -s /opt/codegraph/engine/codegraph-server "$pkg/codegraph-server-linux-${engine_arch}"
COPY --from=engine-build /engine/LICENSE /engine/NOTICE /opt/codegraph/engine/

# The runtime uses installed executables; npm/npx are build-only tools.
RUN rm -rf /usr/local/lib/node_modules/npm && \
    rm -f /usr/local/bin/npm /usr/local/bin/npx

# --------------------------------------------------------
# Runtime user
# --------------------------------------------------------

RUN groupadd --gid 10001 codegraph && \
    useradd \
      --uid 10001 \
      --gid 10001 \
      --create-home \
      --home-dir /home/codegraph \
      --shell /bin/bash \
      codegraph

RUN mkdir -p \
      /workspace \
      /telemetry \
      /projects \
      /generations/v1 \
      /query-control \
      /home/codegraph/.codegraph \
      /opt/codegraph \
    && chown -R 10001:10001 \
      /workspace \
      /telemetry \
      /projects \
      /generations \
      /query-control \
      /home/codegraph \
      /opt/codegraph

# the project's Python ships as sourceless bytecode only: compiled in its own stage, so that no layer of the final
# image holds the sources
FROM runtime-base AS app
COPY scripts/codegraph-supervisor.sh /opt/codegraph/supervisor.sh
COPY scripts/query_generations.py scripts/query_builder.py scripts/query_telemetry.py scripts/query_reader.py scripts/repository_protocol.py scripts/repository_gateway.py /opt/codegraph/
COPY manager/source_file_links.py /opt/codegraph/source_file_links.py

COPY scripts/prepare_model_cache.py /opt/codegraph/prepare_model_cache.py
RUN python3 -m compileall -b -q /opt/codegraph && \
    sed -i 's/\r$//' /opt/codegraph/supervisor.sh && \
    sed -i -E '/(Created|Modified) by/s/ <[^<>@ ]+@[^<>@ ]+>//' /opt/codegraph/supervisor.sh && \
    bash -n /opt/codegraph/supervisor.sh && \
    chmod 0755 /opt/codegraph/supervisor.sh

FROM runtime-base
COPY --from=app /opt/codegraph/*.pyc /opt/codegraph/supervisor.sh /opt/codegraph/

ENV HOME=/home/codegraph

# Disable CodeGraph anonymous telemetry.
ENV CODEGRAPH_TELEMETRY=off

WORKDIR /workspace

USER 10001:10001

EXPOSE 8080

ENTRYPOINT ["/usr/bin/tini", "-s", "--"]

CMD ["/bin/bash", "/opt/codegraph/supervisor.sh"]
