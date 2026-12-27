# codegraph-embedding-openvino, OpenAI embeddings API over
# OpenVINO 2025.3 serving jinaai/jina-code-embeddings-0.5b (pinned revision, CC-BY-NC-4.0) as
# `embeddings_small`. The model is exported to IR (FP16 weights) and verified at build time
# (export.py); the runtime base ships the Intel GPU compute runtime.
FROM python:3.12-slim@sha256:a0f57064cbdcd6285fa45f51237ab0b35ea8ebaed06a1f5973e89e19dfb86704 AS export
ENV PIP_NO_CACHE_DIR=1 HF_HUB_DISABLE_TELEMETRY=1
RUN pip install --extra-index-url https://download.pytorch.org/whl/cpu \
    torch==2.8.0 transformers==4.56.2 huggingface_hub==0.35.3 openvino==2025.3.0 numpy==2.2.6
COPY export.py /build/export.py
RUN python /build/export.py /model

FROM openvino/ubuntu24_runtime:2025.3.0@sha256:9460f012e539bc4d2fc1c54d5c20d4f522cd7982f47152aa472efc15c68a3fa9 AS base
USER root
RUN apt-get update && apt-get upgrade -y && apt-get install -y --no-install-recommends tini curl \
    && rm -rf /var/lib/apt/lists/* \
    && /opt/venv/bin/pip install --no-cache-dir fastapi==0.118.0 uvicorn==0.37.0 tokenizers==0.22.1 \
    && useradd --uid 10001 --user-group --groups video --create-home --home-dir /home/codegraph codegraph
# the base ships the Intel GPU compute runtime 24.48 (2024); the UHD 770 hung in the i915 driver
# ("Fence expiration time out") under it. Compute runtime 26.44.40734.8 + IGC 2.43.9 (Alder Lake: Production,
# validated by Intel on Ubuntu 26.04 / kernel 7.0) and the Level Zero loader 1.34.0, pinned by sha256. OpenVINO stays
# 2025.3: the embedding profile does not change.
RUN set -eu; cd /tmp; mkdir gpu && cd gpu; \
    CR=https://github.com/intel/compute-runtime/releases/download/26.44.40734.8; \
    IGC=https://github.com/intel/intel-graphics-compiler/releases/download/v2.43.9; \
    L0=https://github.com/oneapi-src/level-zero/releases/download/v1.34.0; \
    for url in $IGC/intel-igc-core-2_2.43.9+23453_amd64.deb $IGC/intel-igc-opencl-2_2.43.9+23453_amd64.deb \
        $CR/intel-opencl-icd_26.44.40734.8-0_amd64.deb $CR/libigdgmm12_22.10.2_amd64.deb \
        $CR/libze-intel-gpu1_26.44.40734.8-0_amd64.deb $L0/libze1_1.34.0+u24.04_amd64.deb; do \
        curl -fsSLO "$url"; done; \
    printf '%s  %s\n' \
        552916f771d8ec69a04e88f7c5a760f29c9cb2302dbf721ebde2144eae94817f intel-igc-core-2_2.43.9+23453_amd64.deb \
        aec09bf2e1f30f6bfb79597a42b3f7d9935c5835c5cfbf863f28ceff48fc88d6 intel-igc-opencl-2_2.43.9+23453_amd64.deb \
        9d54a23957cb695a9602d389e70d124b3734331a732e7e20074bb6894e221d22 intel-opencl-icd_26.44.40734.8-0_amd64.deb \
        053fceadb84a1d2f9a30a0d1bc9b16424b3f1a90cc49900fcd80aadcf25c8a4d libigdgmm12_22.10.2_amd64.deb \
        9e0a335ffeee6d38974b275d074ef2a95c48ddddbd507af810418857278e8142 libze-intel-gpu1_26.44.40734.8-0_amd64.deb \
        45210e4549cd965ad7b9f160eefe53cbcdba01af341bea7ac7ba0aedeeb613ba libze1_1.34.0+u24.04_amd64.deb \
        | sha256sum -c -; \
    apt-get update; \
    (dpkg -s intel-level-zero-gpu >/dev/null 2>&1 && apt-get purge -y intel-level-zero-gpu || true); \
    (dpkg -s level-zero >/dev/null 2>&1 && apt-get purge -y level-zero || true); \
    apt-get install -y --no-install-recommends ./*.deb; \
    cd /tmp && rm -rf gpu /var/lib/apt/lists/*; \
    dpkg-query -W intel-opencl-icd libze-intel-gpu1 intel-igc-core-2 libze1
WORKDIR /opt/codegraph-embedding
ENV HOME=/home/codegraph \
    CODEGRAPH_EMBEDDING_MODEL=embeddings_small \
    CODEGRAPH_EMBEDDING_LISTEN=0.0.0.0:8000 \
    CODEGRAPH_OPENVINO_DEVICE=CPU
EXPOSE 8000

# Bundled variant (LAN registry, current cluster): the model exported and verified at build time.
FROM base AS runtime
COPY --from=export /model /opt/model
COPY server.py /opt/codegraph-embedding/server.py
ENV CODEGRAPH_EMBEDDING_MODEL_DIR=/opt/model
HEALTHCHECK --interval=15s --timeout=3s --start-period=300s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8000/ready >/dev/null || exit 1

# public variant (Docker Hub), no model weights: the server downloads the pinned revision and
# exports it with export.py's verification at the first start, into CODEGRAPH_EMBEDDING_MODEL_DIR (a volume).
FROM base AS public-build
RUN /opt/venv/bin/pip install --no-cache-dir --extra-index-url https://download.pytorch.org/whl/cpu \
    torch==2.8.0 transformers==4.56.2 huggingface_hub==0.35.3 numpy==2.2.6

# the project's Python ships as sourceless bytecode only: compiled in its own stage, so that no layer of the final
# image holds the sources
FROM public-build AS public-app
COPY server.py export.py /opt/codegraph-embedding/
RUN python -m compileall -b -q /opt/codegraph-embedding

FROM public-build AS public
COPY --from=public-app /opt/codegraph-embedding/*.pyc /opt/codegraph-embedding/
RUN mkdir -p /cache && chown 10001:10001 /cache
ENV CODEGRAPH_EMBEDDING_MODEL_DIR=/cache/model \
    CODEGRAPH_EMBEDDING_MODEL_EXPORT=1
HEALTHCHECK --interval=15s --timeout=3s --start-period=1800s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8000/ready >/dev/null || exit 1
USER 10001:10001
ENTRYPOINT ["/usr/bin/tini", "--", "python", "/opt/codegraph-embedding/server.pyc"]

FROM runtime
USER 10001:10001
ENTRYPOINT ["/usr/bin/tini", "--", "python", "/opt/codegraph-embedding/server.py"]
