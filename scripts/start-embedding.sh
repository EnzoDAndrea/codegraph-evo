#!/usr/bin/env bash
# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
# Start the embedding service of the Compose stack for
# this machine and the stack with it. Detection and oMLX are shared with deploy-public/codegraph.sh
# (deploy-public/lib/embedding-backend.sh):
#
#   macOS on Apple Silicon    -> native: oMLX on the host (jina-code-embeddings-0.5b), via the `embedding-native` proxy
#   NVIDIA container runtime  -> cuda: vLLM + jinaai/jina-code-embeddings-0.5b
#   Intel GPU seen by OpenVINO-> openvino: codegraph-embedding-openvino (amd64)
#   otherwise                 -> cpu: codegraph-embedding container (Jina Code V2)
#
# EMBEDDING_BACKEND=native|cuda|openvino|cpu forces a backend; a forced backend the machine cannot run is an error
# (no implicit fallback). The model of an installation is fixed: the backend chosen at the first start is recorded
# and a different one is refused unless EMBEDDING_REINDEX=1 (another model means other vectors: reindex).
#
# Usage: scripts/start-embedding.sh {up|down|status}
#   CODEGRAPH_EMBEDDING_KEY_FILE  private file with the API key (required)
#   COMPOSE                       compose command (default: docker compose -f docker-compose.yml -f compose.embedding.yaml)
set -euo pipefail

action="${1:-}"
[[ "$action" == up || "$action" == down || "$action" == status ]] || { echo 'Usage: scripts/start-embedding.sh {up|down|status}' >&2; exit 2; }
checkout="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
state="${XDG_STATE_HOME:-$HOME/.local/state}/codegraph-embedding"
mkdir -p "$state"
read -r -a compose <<< "${COMPOSE:-docker compose -f $checkout/docker-compose.yml -f $checkout/compose.embedding.yaml}"
: "${CODEGRAPH_EMBEDDING_KEY_FILE:?Set CODEGRAPH_EMBEDDING_KEY_FILE to a private file with the embedding API key}"
export CODEGRAPH_EMBEDDING_KEY_FILE

# shellcheck source=../deploy-public/lib/embedding-backend.sh
source "$checkout/deploy-public/lib/embedding-backend.sh"
export OMLX_PORT="${OMLX_PORT:-8765}"
openvino_image="${CODEGRAPH_EMBEDDING_OPENVINO_IMAGE:-codegraph-embedding-openvino:local}"

case "$action" in
    status)
        echo "backend: $(cat "$state/backend" 2>/dev/null || echo none)"
        [[ -f "$state/omlx.pid" ]] && kill -0 "$(cat "$state/omlx.pid")" 2>/dev/null && echo "oMLX pid $(cat "$state/omlx.pid")"
        "${compose[@]}" ps
        ;;
    down)
        backend="$(cat "$state/backend" 2>/dev/null || echo cpu)"
        "${compose[@]}" --profile "$backend" down
        cg_omlx_down "$state"
        ;;
    up)
        cg_detect_backend "$openvino_image" || exit 1
        backend=$CG_BACKEND
        previous="$(cat "$state/backend" 2>/dev/null || true)"
        if [[ -n "$previous" && "$previous" != "$backend" && "${EMBEDDING_REINDEX:-}" != 1 ]]; then
            echo "this installation uses the $previous embedding backend; $backend serves another model (other vectors)." >&2
            echo 'Set EMBEDDING_REINDEX=1 to switch and reindex every repository.' >&2
            exit 1
        fi
        echo "$backend" > "$state/backend"
        # prefixes and vector profile identity of the backend
        while IFS= read -r line; do
            name=${line%%=*}; value=${line#*=}; value=${value#\'}; value=${value%\'}
            export "$name=$value"
        done < <(cg_backend_settings "$backend")
        export RENDER_GID="${CG_RENDER_GID:-109}"
        cdi=()  # the GPU chosen by cg_nvidia_probe (CDI device or driver reservation by UUID)
        [[ "$backend" == cuda && "${CG_NVIDIA_MODE:-}" == cdi ]] && cdi=(-f "$checkout/compose.gpu-cdi.yaml")
        [[ "$backend" == cuda && "${CG_NVIDIA_MODE:-}" == gpus ]] && cdi=(-f "$checkout/compose.gpu-uuid.yaml")
        [[ "$backend" == native ]] && cg_omlx_up "$state" "$CODEGRAPH_EMBEDDING_KEY_FILE" "$OMLX_PORT"
        "${compose[@]}" ${cdi[@]+"${cdi[@]}"} --profile "$backend" up -d
        echo "embedding backend: $backend (model alias embeddings_small)"
        ;;
esac
