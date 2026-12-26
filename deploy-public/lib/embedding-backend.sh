# shellcheck shell=bash
# embedding backend of a Compose installation, shared by deploy-public/codegraph.sh and
# scripts/start-embedding.sh (sourced, never executed).
#
#   macOS on Apple Silicon      -> native:   oMLX on the host serving jinaai/jina-code-embeddings-0.5b
#   NVIDIA GPU usable by Docker -> cuda:     vLLM + jinaai/jina-code-embeddings-0.5b (amd64, arm64)
#   Intel GPU usable by OpenVINO-> openvino: codegraph-embedding-openvino (amd64 only)
#   otherwise                   -> cpu:      codegraph-embedding, Jina Code V2 (ONNX)
#
# EMBEDDING_BACKEND=native|cuda|openvino|cpu forces a backend; a forced backend the machine cannot run is an error,
# never an implicit fallback. Functions print diagnostics on stderr and the result on stdout.

JINA_REPOSITORY=jinaai/jina-code-embeddings-0.5b
JINA_REVISION=4db235132dafbe56a8b9c5f59b59795ecf58a4a7
JINA_QUERY_PREFIX='Find the most relevant code snippet given the following query:\n'
JINA_DOCUMENT_PREFIX='Candidate code snippet:\n'
# sha256 of every file of the pinned revision served by oMLX (verified after download)
JINA_FILES=(
  "1_Pooling/config.json ae4d29372f10e4235670fd13c1a05af0f72f852308b7eaa6c13401fa8f9df656"
  "config.json 9ae2cc0f76583dc60a377f31661375b089d215f77583848181cda32bec9848a0"
  "config_sentence_transformers.json bcb2a4ddfa892851f071f868a2d4863c31180a1199626bf072ff7b1b9f6c22b7"
  "merges.txt 85407d96ccd088398c5df07b7c764ed04dcc084b0e746f70016c16968be5e490"
  "modules.json 84e40c8e006c9b1d6c122e02cba9b02458120b5fb0c87b746c41e0207cf642cf"
  "vocab.json ca10d7e9fb3ed18575dd1e277a2579c16d108e32f27439684afa0e10b1440910"
  "model.safetensors e4be672e203959409ac76ded4387f324d17539f3456cab628bd66bd5d0439675"
)
PROBE_IMAGE=${PROBE_IMAGE:-debian:trixie-slim}

cg_arch() {
  case "$(uname -m)" in
    x86_64|amd64) echo amd64 ;;
    aarch64|arm64) echo arm64 ;;
    *) echo "unsupported architecture $(uname -m) (amd64 or arm64)" >&2; return 1 ;;
  esac
}

# NVIDIA: the container runtime must expose a GPU, not only the host driver. Call directly, never in $(...).
# Sets CG_NVIDIA_MODE (gpus = driver reservation, cdi = CDI device), the chosen GPU (CG_GPU_UUID) and how it is
# exposed: EMBEDDING_GPU_UUID (driver: device_ids), EMBEDDING_CDI_DEVICE (CDI) and, when the CDI specs only offer
# `all`, EMBEDDING_CUDA_VISIBLE_DEVICES (index in PCI order). The chosen GPU: EMBEDDING_GPU (UUID or index) if set,
# else the GPU that does not drive a display with the most free memory (never the desktop GPU when another exists).
# A display GPU is one with a monitor attached (`display_attached`, drivers 565+) or an active display
# (`display_active`): under Wayland `display_active` stays Disabled on the desktop GPU, so
# both are read; drivers without `display_attached` fall back to the 4-column query.
QUERY=(sh -c 'nvidia-smi --query-gpu=index,uuid,display_attached,display_active,memory.free --format=csv,noheader,nounits 2>/dev/null || nvidia-smi --query-gpu=index,uuid,display_active,memory.free --format=csv,noheader,nounits')

cg_cdi_kinds() {  # NVIDIA CDI kinds declared on this host
  local file
  for file in /etc/cdi/* /var/run/cdi/*; do
    [[ -f "$file" ]] && grep -qi nvidia "$file" || continue
    grep -oE '"?kind"?[[:space:]]*:[[:space:]]*"?[A-Za-z0-9._/-]+' "$file" | head -1 | sed -E 's/.*:[[:space:]]*"?//'
  done | sort -u
}

cg_cdi_files_with() {  # CDI kinds whose spec declares a device named $1
  local file
  for file in /etc/cdi/* /var/run/cdi/*; do
    [[ -f "$file" ]] && grep -q -- "$1" "$file" || continue
    grep -oE '"?kind"?[[:space:]]*:[[:space:]]*"?[A-Za-z0-9._/-]+' "$file" | head -1 | sed -E 's/.*:[[:space:]]*"?//'
  done
}

cg_choose_gpu() {  # stdin: query rows -> "index uuid" of the chosen GPU
  awk -F', *' -v want="${EMBEDDING_GPU:-}" '
    { idx=$1; uuid=$2
      if (NF >= 5) { display=($3 == "Yes" || $4 == "Enabled") ? 1 : 0; free=$5 + 0 }
      else { display=($3 == "Enabled") ? 1 : 0; free=$4 + 0 }
      if (want != "" && (want == idx || want == uuid)) { print idx, uuid; found=1; exit }
      if (!seen || display < bdisplay || (display == bdisplay && free > bfree)) { seen=1; bidx=idx; buuid=uuid; bdisplay=display; bfree=free } }
    END { if (!found) { if (want != "") exit 1; if (seen) print bidx, buuid; else exit 1 } }'
}

cg_nvidia_probe() {
  CG_NVIDIA_MODE=""; CG_GPU_UUID=""; EMBEDDING_GPU_UUID=""; EMBEDDING_CUDA_VISIBLE_DEVICES=""
  local rows="" kind all="" chosen index device
  if [[ -n "${EMBEDDING_CDI_DEVICE:-}" ]]; then  # the operator's explicit CDI device
    rows=$(docker run --rm --device "$EMBEDDING_CDI_DEVICE" "$PROBE_IMAGE" "${QUERY[@]}" 2>/dev/null) \
      || { echo "EMBEDDING_CDI_DEVICE=$EMBEDDING_CDI_DEVICE is not usable by the containers" >&2; return 1; }
    CG_NVIDIA_MODE=cdi; CG_GPU_UUID=$(cg_choose_gpu <<< "$rows" | cut -d' ' -f2)
    export EMBEDDING_CDI_DEVICE; return 0
  fi
  if rows=$(docker run --rm --gpus all "$PROBE_IMAGE" "${QUERY[@]}" 2>/dev/null) && [[ -n "$rows" ]]; then
    CG_NVIDIA_MODE=gpus
  else
    rows=""
    for kind in $(cg_cdi_kinds); do
      if rows=$(docker run --rm --device "$kind=all" "$PROBE_IMAGE" "${QUERY[@]}" 2>/dev/null) && [[ -n "$rows" ]]; then
        CG_NVIDIA_MODE=cdi; all="$kind=all"; break
      fi
      rows=""
    done
  fi
  [[ -n "$rows" ]] || return 1
  chosen=$(cg_choose_gpu <<< "$rows") || { echo "EMBEDDING_GPU=$EMBEDDING_GPU is not one of the GPUs" >&2; return 1; }
  index=${chosen%% *}; CG_GPU_UUID=${chosen##* }
  echo "NVIDIA GPU for embedding: $CG_GPU_UUID (index $index of $(wc -l <<< "$rows"))" >&2
  if [[ "$CG_NVIDIA_MODE" == gpus ]]; then
    EMBEDDING_GPU_UUID=$CG_GPU_UUID
  else
    EMBEDDING_CDI_DEVICE=""
    for kind in $(cg_cdi_files_with "$CG_GPU_UUID"); do  # a CDI device for exactly that GPU
      device="$kind=$CG_GPU_UUID"
      if [[ "$(docker run --rm --device "$device" "$PROBE_IMAGE" nvidia-smi -L 2>/dev/null)" == *"$CG_GPU_UUID"* ]]; then
        EMBEDDING_CDI_DEVICE=$device; break
      fi
    done
    if [[ -z "$EMBEDDING_CDI_DEVICE" ]]; then  # only `all`: every GPU is mounted, CUDA sees the chosen one
      EMBEDDING_CDI_DEVICE=$all; EMBEDDING_CUDA_VISIBLE_DEVICES=$index
    fi
  fi
  export EMBEDDING_CDI_DEVICE EMBEDDING_GPU_UUID EMBEDDING_CUDA_VISIBLE_DEVICES
}

# Intel render node (vendor 0x8086) on Linux; prints its group id.
cg_intel_render_gid() {
  local node vendor
  for node in /sys/class/drm/renderD*; do
    [[ -e "$node/device/vendor" ]] || continue
    vendor=$(cat "$node/device/vendor")
    if [[ "$vendor" == 0x8086 && -e "/dev/dri/${node##*/}" ]]; then
      stat -c %g "/dev/dri/${node##*/}"; return 0
    fi
  done
  return 1
}

# OpenVINO must list a GPU from inside the image (driver, compute runtime and permissions together).
cg_openvino_gpu_works() {
  local image=$1 gid=$2
  docker run --rm --device /dev/dri:/dev/dri --group-add "$gid" --entrypoint python "$image" -c \
    'import openvino as ov, sys; d = ov.Core().available_devices; print(d); sys.exit(0 if any(x.startswith("GPU") for x in d) else 1)' \
    >/dev/null 2>&1
}

# cg_openvino_image IMAGE: makes the image available; a caller that builds its images redefines it.
cg_openvino_image() { docker pull -q "$1" >/dev/null 2>&1 || true; }

# cg_detect_backend OPENVINO_IMAGE: sets CG_BACKEND (and CG_NVIDIA_MODE / CG_RENDER_GID when relevant) in the
# caller's shell; call it directly, never in $(...).
cg_detect_backend() {
  local openvino_image=$1 arch os
  arch=$(cg_arch) || return 1
  os=$(uname -s)
  CG_NVIDIA_MODE=""; CG_RENDER_GID=""; CG_BACKEND=""
  case "${EMBEDDING_BACKEND:-auto}" in
    auto) ;;
    native)
      [[ "$os" == Darwin && "$arch" == arm64 ]] || { echo 'EMBEDDING_BACKEND=native needs macOS on Apple Silicon (oMLX)' >&2; return 1; }
      CG_BACKEND=native; return 0 ;;
    cuda)
      cg_nvidia_probe || { echo 'EMBEDDING_BACKEND=cuda but no container can use an NVIDIA GPU (driver / nvidia-container-toolkit / CDI)' >&2; return 1; }
      CG_BACKEND=cuda; return 0 ;;
    openvino)
      [[ "$os" == Linux && "$arch" == amd64 ]] || { echo 'EMBEDDING_BACKEND=openvino needs Linux amd64 (Intel GPU)' >&2; return 1; }
      CG_RENDER_GID=$(cg_intel_render_gid) || { echo 'EMBEDDING_BACKEND=openvino but no Intel render node in /dev/dri' >&2; return 1; }
      cg_openvino_image "$openvino_image"
      cg_openvino_gpu_works "$openvino_image" "$CG_RENDER_GID" || { echo 'EMBEDDING_BACKEND=openvino but OpenVINO sees no GPU (driver/compute runtime)' >&2; return 1; }
      CG_BACKEND=openvino; return 0 ;;
    cpu) CG_BACKEND=cpu; return 0 ;;
    *) echo "unknown EMBEDDING_BACKEND $EMBEDDING_BACKEND (native|cuda|openvino|cpu)" >&2; return 1 ;;
  esac
  if [[ "$os" == Darwin ]]; then
    [[ "$arch" == arm64 ]] && CG_BACKEND=native || CG_BACKEND=cpu
    return 0
  fi
  if cg_nvidia_probe; then
    CG_BACKEND=cuda; return 0
  fi
  # an explicit GPU choice that does not work is an error, never a silent CPU fallback
  [[ -z "${EMBEDDING_CDI_DEVICE:-}${EMBEDDING_GPU:-}" ]] || return 1
  if [[ "$arch" == amd64 ]] && CG_RENDER_GID=$(cg_intel_render_gid); then
    echo "Intel GPU found: checking OpenVINO" >&2
    cg_openvino_image "$openvino_image"
    if cg_openvino_gpu_works "$openvino_image" "$CG_RENDER_GID"; then
      CG_BACKEND=openvino; return 0
    fi
    echo 'Intel GPU not usable by OpenVINO: CPU backend' >&2
  fi
  CG_BACKEND=cpu
}

# Settings of the runtime controller for a backend (prefixes and vector profile identity).
cg_backend_settings() {
  case "$1" in
    cuda)
      printf "CODEGRAPH_EMBEDDING_QUERY_PREFIX='%s'\n" "$JINA_QUERY_PREFIX"
      printf "CODEGRAPH_EMBEDDING_DOCUMENT_PREFIX='%s'\n" "$JINA_DOCUMENT_PREFIX"
      printf "CODEGRAPH_EMBEDDING_PROFILE_ID='%s'\n" "vllm-0.31.0:$JINA_REPOSITORY@$JINA_REVISION:float32:last:normalized" ;;
    openvino)  # the server declares its own profile (export report)
      printf "CODEGRAPH_EMBEDDING_QUERY_PREFIX='%s'\n" "$JINA_QUERY_PREFIX"
      printf "CODEGRAPH_EMBEDDING_DOCUMENT_PREFIX='%s'\n" "$JINA_DOCUMENT_PREFIX" ;;
    native)
      printf "CODEGRAPH_EMBEDDING_QUERY_PREFIX='%s'\n" "$JINA_QUERY_PREFIX"
      printf "CODEGRAPH_EMBEDDING_DOCUMENT_PREFIX='%s'\n" "$JINA_DOCUMENT_PREFIX"
      printf "CODEGRAPH_EMBEDDING_PROFILE_ID='%s'\n" "omlx:$JINA_REPOSITORY@$JINA_REVISION:bfloat16:last:normalized" ;;
    cpu) ;;
  esac
}

# ---- oMLX (macOS, Apple Silicon) ------------------------------------------------------------------------------------

cg_omlx_bin() {
  if command -v omlx >/dev/null 2>&1; then command -v omlx; return 0; fi
  if [[ -x "$HOME/.omlx/bin/omlx" ]]; then echo "$HOME/.omlx/bin/omlx"; return 0; fi
  if command -v brew >/dev/null 2>&1; then
    echo 'installing oMLX with Homebrew (brew tap jundot/omlx)' >&2
    brew tap jundot/omlx https://github.com/jundot/omlx >&2 && brew install jundot/omlx/omlx >&2 || return 1
    command -v omlx; return 0
  fi
  echo 'oMLX not found: install it (https://github.com/jundot/omlx: Homebrew or the macOS app), then retry' >&2
  return 1
}

# Pinned model files in MODELS/embeddings_small (the directory name is the API model id; "embed" makes oMLX load it
# as an embedding model), each verified by sha256; a mismatch is removed and is an error.
cg_omlx_model() {
  local dir=$1/embeddings_small entry file sum url
  mkdir -p "$dir"
  for entry in "${JINA_FILES[@]}"; do
    file=${entry%% *}; sum=${entry##* }
    if [[ -f "$dir/$file" ]] && [[ "$(shasum -a 256 "$dir/$file" | cut -d' ' -f1)" == "$sum" ]]; then continue; fi
    mkdir -p "$(dirname "$dir/$file")"
    url="https://huggingface.co/$JINA_REPOSITORY/resolve/$JINA_REVISION/$file"
    echo "downloading $file" >&2
    curl -fL --retry 3 -o "$dir/$file.part" "$url" || { rm -f "$dir/$file.part"; return 1; }
    if [[ "$(shasum -a 256 "$dir/$file.part" | cut -d' ' -f1)" != "$sum" ]]; then
      rm -f "$dir/$file.part"; echo "checksum mismatch for $file" >&2; return 1
    fi
    mv -f "$dir/$file.part" "$dir/$file"
  done
}

# cg_omlx_up STATE KEY_FILE PORT: oMLX on 127.0.0.1:PORT (Docker Desktop forwards host.docker.internal to the host
# loopback), own base path (never the user's ~/.omlx settings), API key from the file through the environment.
cg_omlx_up() {
  local state=$1 key_file=$2 port=$3 bin pid
  bin=$(cg_omlx_bin) || return 1
  mkdir -p "$state/omlx/models"
  cg_omlx_model "$state/omlx/models" || return 1
  if [[ -f "$state/omlx.pid" ]] && kill -0 "$(cat "$state/omlx.pid")" 2>/dev/null; then
    echo "oMLX already running (pid $(cat "$state/omlx.pid"))" >&2
  else
    OMLX_API_KEY="$(cat "$key_file")" nohup "$bin" serve --base-path "$state/omlx" --model-dir "$state/omlx/models" \
      --host 127.0.0.1 --port "$port" --headless >> "$state/omlx.log" 2>&1 &
    pid=$!
    echo "$pid" > "$state/omlx.pid"
  fi
  for _ in $(seq 1 180); do
    if curl -fsS -H "Authorization: Bearer $(cat "$key_file")" -H 'Content-Type: application/json' \
         -d '{"model":"embeddings_small","input":["ready"]}' "http://127.0.0.1:$port/v1/embeddings" >/dev/null 2>&1; then
      return 0
    fi
    kill -0 "$(cat "$state/omlx.pid")" 2>/dev/null || { echo "oMLX exited; see $state/omlx.log" >&2; return 1; }
    sleep 2
  done
  echo "oMLX not ready after 6 minutes; see $state/omlx.log" >&2
  return 1
}

cg_omlx_down() {
  local state=$1
  if [[ -f "$state/omlx.pid" ]]; then
    kill "$(cat "$state/omlx.pid")" 2>/dev/null || true
    rm -f "$state/omlx.pid"
  fi
}
