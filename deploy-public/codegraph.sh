#!/usr/bin/env bash
# CodeGraph on this machine, with images built from this repository or published ones.
#
#   ./codegraph.sh up       generate the secrets (first run), choose the embedding backend, build and start
#   ./codegraph.sh down     stop (volumes and secrets are kept)
#   ./codegraph.sh status   backend, services, endpoints
#   ./codegraph.sh logs [service]
#
# Images: built here from the sources of this repository, for the architecture of the machine; unchanged sources are
# not built again. CODEGRAPH_VERSION=X.Y.Z uses the published images of that version instead (Docker Hub, or
# CODEGRAPH_IMAGE_REPOSITORY), without building. Embedding backend:
# NVIDIA GPU -> vLLM (cuda); Intel GPU usable by OpenVINO (amd64) -> openvino; macOS on Apple Silicon -> oMLX on
# the host (native); otherwise -> cpu. EMBEDDING_BACKEND=cuda|openvino|native|cpu forces one. The backend of an
# installation is fixed (other model = other vectors): switching needs EMBEDDING_REINDEX=1 and a reindex.
# Secrets live in ./secret (generated once, never regenerated, never committed).
set -euo pipefail
umask 077

HERE="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
SECRET="$HERE/secret"
DATA="$HERE/data"
# shellcheck source=lib/embedding-backend.sh
source "$HERE/lib/embedding-backend.sh"

SOURCES="$(dirname -- "$HERE")"
if [[ -n "${CODEGRAPH_VERSION:-}" ]]; then
  LOCAL_BUILD=0
  : "${CODEGRAPH_IMAGE_REPOSITORY:=docker.io/enzodandrea}"
else
  # `localhost/` is never looked up on Docker Hub
  LOCAL_BUILD=1; CODEGRAPH_IMAGE_REPOSITORY=localhost/codegraph-evo; CODEGRAPH_VERSION=local
fi
: "${OMLX_PORT:=8765}"
export CODEGRAPH_IMAGE_REPOSITORY CODEGRAPH_VERSION OMLX_PORT
OPENVINO_IMAGE="$CODEGRAPH_IMAGE_REPOSITORY/codegraph-embedding-openvino:$CODEGRAPH_VERSION"

die() { echo "codegraph: $*" >&2; exit 1; }

# build_image NAME CONTEXT DOCKERFILE [TARGET], paths relative to the repository
build_image() {
  local image="$CODEGRAPH_IMAGE_REPOSITORY/$1:$CODEGRAPH_VERSION"
  [[ -f "$SOURCES/$3" ]] || die "$SOURCES/$3 not found: keep deploy-public inside the repository, or set CODEGRAPH_VERSION to use published images"
  echo "building $1 (the first build of the engine takes several minutes)" >&2
  docker build --provenance=false -t "$image" -f "$SOURCES/$3" ${4:+--target "$4"} "$SOURCES/$2" >&2 || die "build of $1 failed"
}

build_images() {
  build_image codegraph-mcp . Dockerfile
  build_image codegraph-manager manager manager/Dockerfile
  build_image codegraph-web-ui web-ui web-ui/Dockerfile
  case "$BACKEND" in
    cpu) build_image codegraph-embedding . Dockerfile.embedding ;;
    openvino) cg_openvino_image ;;
  esac
  # The images of a build share a tag taken from their content: new sources give a new tag, and only then the runtime
  # controller replaces the containers of the repositories.
  local name names ids version
  names=(codegraph-mcp codegraph-manager codegraph-web-ui)
  [[ "$BACKEND" == cpu ]] && names+=(codegraph-embedding)
  [[ "$BACKEND" == openvino ]] && names+=(codegraph-embedding-openvino)
  ids=$(for name in "${names[@]}"; do docker image inspect --format '{{.Id}}' "$CODEGRAPH_IMAGE_REPOSITORY/$name:local"; done) \
    || die 'a built image is missing'
  version="local-$(printf '%s' "$ids" | cksum | cut -d' ' -f1)"
  for name in "${names[@]}"; do
    docker tag "$CODEGRAPH_IMAGE_REPOSITORY/$name:local" "$CODEGRAPH_IMAGE_REPOSITORY/$name:$version"
  done
  CODEGRAPH_VERSION=$version
}

# used by cg_detect_backend before it checks an Intel GPU
if (( LOCAL_BUILD )); then
  cg_openvino_image() { build_image codegraph-embedding-openvino embedding-openvino embedding-openvino/Dockerfile public; }
fi

require_tools() {
  command -v docker >/dev/null || die 'Docker is required (https://docs.docker.com/get-docker/)'
  docker info >/dev/null 2>&1 || die 'the Docker daemon is not reachable'
  local version
  version=$(docker compose version --short 2>/dev/null) || die 'Docker Compose v2 is required (docker compose)'
  version=${version#v}
  # volume subpath mounts (registry of the repository runtimes) need Compose 2.27+
  [[ "$(printf '%s\n2.27.0\n' "$version" | sort -V | head -1)" == 2.27.0 ]] || die "Docker Compose $version: 2.27 or newer required"
  command -v curl >/dev/null || die 'curl is required'
}

random_hex() {
  if command -v openssl >/dev/null; then openssl rand -hex "$1"; else od -An -tx1 -N"$1" /dev/urandom | tr -d ' \n'; fi
}
random_base64() {
  if command -v openssl >/dev/null; then openssl rand -base64 "$1"; else head -c "$1" /dev/urandom | base64; fi
}

# Secrets already in ./secret are always reused, never regenerated. Missing ones are generated, keeping the coupled
# values equal (mcp_api_key = MCP_PROXY_API_KEY). A missing key that protects existing data (PostgreSQL password or
# credentials master key while the database volume exists) is refused: a new one would make the data unreadable.
FIRST_START=0  # 1 when this run generated the administrator bootstrap token (first start of the installation)

env_value() { [[ -f "$SECRET/.env" ]] && sed -n "s/^$1=//p" "$SECRET/.env" | tail -1; }

ensure_secrets() {
  mkdir -p "$SECRET"; chmod 700 "$SECRET"
  local data_exists=0 name value generated=()
  docker volume inspect "${CODEGRAPH_PROJECT:?}_postgres18-data" >/dev/null 2>&1 && data_exists=1
  if (( data_exists )); then
    [[ -n "$(env_value POSTGRES_PASSWORD)" ]] || die "secret/.env has no POSTGRES_PASSWORD but the database volume exists: restore secret/ from your backup"
    [[ -f "$SECRET/credentials_master_key" ]] || die "secret/credentials_master_key is missing but the database volume exists: restore secret/ from your backup"
  fi
  [[ -f "$SECRET/.env" ]] || { echo "# generated by codegraph.sh; never commit or share" > "$SECRET/.env"; }
  # MCP key: the file and .env must hold the same value; an existing one wins
  value=$(env_value MCP_PROXY_API_KEY)
  [[ -z "$value" && -f "$SECRET/mcp_api_key" ]] && value=$(tr -d '\n' < "$SECRET/mcp_api_key")
  [[ -z "$value" ]] && { value=$(random_hex 32); generated+=(MCP_PROXY_API_KEY); }
  [[ -n "$(env_value MCP_PROXY_API_KEY)" ]] || echo "MCP_PROXY_API_KEY=$value" >> "$SECRET/.env"
  [[ -f "$SECRET/mcp_api_key" ]] || { printf '%s\n' "$value" > "$SECRET/mcp_api_key"; generated+=(mcp_api_key); }
  [[ "$(tr -d '\n' < "$SECRET/mcp_api_key")" == "$(env_value MCP_PROXY_API_KEY)" ]] \
    || die 'secret/mcp_api_key and MCP_PROXY_API_KEY in secret/.env differ: make them equal'
  for name in POSTGRES_PASSWORD MANAGER_API_KEY ADMIN_BOOTSTRAP_TOKEN; do
    if [[ -z "$(env_value "$name")" ]]; then
      [[ "$name" == POSTGRES_PASSWORD ]] && value=$(random_hex 24) || value=$(random_hex 32)
      echo "$name=$value" >> "$SECRET/.env"; generated+=("$name")
      [[ "$name" == ADMIN_BOOTSTRAP_TOKEN ]] && FIRST_START=1
    fi
  done
  chmod 600 "$SECRET/.env"
  [[ -f "$SECRET/credentials_master_key" ]] || { random_base64 32 > "$SECRET/credentials_master_key"; generated+=(credentials_master_key); }
  for name in memory_service_key embedding_api_key; do
    [[ -f "$SECRET/$name" ]] || { random_hex 32 > "$SECRET/$name"; generated+=("$name"); }
  done
  # mounted read-only into the containers (uid 10001); the 0700 directory keeps other host users out
  chmod 644 "$SECRET/credentials_master_key" "$SECRET/mcp_api_key" "$SECRET/memory_service_key" "$SECRET/embedding_api_key"
  if (( ${#generated[@]} )); then
    echo "generated in secret/: ${generated[*]} (keep a private backup of secret/)"
  else
    echo 'using the existing secrets in secret/'
  fi
}

# Installation settings (secret/install.env), chosen once and then reused: Compose project name and host ports. A
# project `codegraph` started from another directory, or a busy port, is never taken over: the next free one is used.
port_busy() { (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null; }

free_port() {  # first free port from $1, not in the rest of the arguments
  local start=$1 port taken used; shift
  for ((port = start; port < start + 200 && port < 65536; port++)); do
    taken=0
    for used in "$@"; do [[ "$used" == "$port" ]] && taken=1; done
    (( taken )) || port_busy "$port" || { echo "$port"; return 0; }
  done
  return 1
}

project_elsewhere() {  # a Compose project $1 whose files are not in this folder
  docker compose ls -a --format json 2>/dev/null | tr '}' '\n' | grep -F "\"Name\":\"$1\"" | grep -vqF "$HERE/"
}

ensure_install() {
  if [[ ! -f "$SECRET/install.env" ]]; then
    local project=${CODEGRAPH_PROJECT:-} n=1 ui api mcp
    if [[ -z "$project" ]]; then
      project=codegraph
      while project_elsewhere "$project"; do
        n=$((n + 1))
        if (( n == 2 )); then project=codegraph-public; else project="codegraph-public-$((n - 1))"; fi
      done
    fi
    ui=${WEB_UI_PORT:-$(free_port 8080)}; api=${MANAGER_PORT:-$(free_port 8081 "$ui")}
    mcp=${MCP_HOST_PORT:-$(free_port 8090 "$ui" "$api")}
    {
      echo "# generated by codegraph.sh: settings of this installation (edit with the stack down)"
      echo "CODEGRAPH_PROJECT=$project"
      echo "WEB_UI_PORT=$ui"
      echo "MANAGER_PORT=$api"
      echo "MCP_HOST_PORT=$mcp"
    } > "$SECRET/install.env"
    [[ "$project" == codegraph ]] || echo "Compose project 'codegraph' belongs to another installation: using '$project'"
  fi
  set -a
  # shellcheck disable=SC1091
  source "$SECRET/install.env"
  set +a
}

docker_socket() {
  local host
  host=$(docker context inspect --format '{{.Endpoints.docker.Host}}' 2>/dev/null || true)
  if [[ "$(uname -s)" == Darwin || "$host" != unix://* ]]; then echo /var/run/docker.sock; else echo "${host#unix://}"; fi
}

compose() {
  local files=(-f "$HERE/docker-compose.yml")
  if [[ "${BACKEND:-}" == cuda ]]; then
    [[ "${CG_NVIDIA_MODE:-}" == cdi ]] && files+=(-f "$HERE/compose.gpu-cdi.yaml")
    [[ "${CG_NVIDIA_MODE:-}" == gpus && -n "${EMBEDDING_GPU_UUID:-}" ]] && files+=(-f "$HERE/compose.gpu-uuid.yaml")
  fi
  local envs=(--env-file "$SECRET/install.env" --env-file "$SECRET/.env")
  [[ -f "$SECRET/backend.env" ]] && envs+=(--env-file "$SECRET/backend.env")
  docker compose --project-directory "$HERE" "${envs[@]}" "${files[@]}" "$@"
}

load_backend() {
  [[ -f "$SECRET/backend.env" ]] || return 1
  # shellcheck disable=SC1091
  source "$SECRET/backend.env"
  BACKEND=$EMBEDDING_BACKEND_IN_USE
  export RENDER_GID="${RENDER_GID:-}" CG_NVIDIA_MODE="${CG_NVIDIA_MODE:-}" EMBEDDING_CDI_DEVICE="${EMBEDDING_CDI_DEVICE:-}" \
    EMBEDDING_GPU_UUID="${EMBEDDING_GPU_UUID:-}" EMBEDDING_CUDA_VISIBLE_DEVICES="${EMBEDDING_CUDA_VISIBLE_DEVICES:-}"
}

choose_backend() {
  local detected previous=""
  [[ -f "$SECRET/backend.env" ]] && previous=$(sed -n 's/^EMBEDDING_BACKEND_IN_USE=//p' "$SECRET/backend.env")
  cg_detect_backend "$OPENVINO_IMAGE" || exit 1
  detected=$CG_BACKEND
  if [[ -n "$previous" && "$previous" != "$detected" ]]; then
    if [[ "${EMBEDDING_REINDEX:-}" != 1 ]]; then
      if [[ -z "${EMBEDDING_BACKEND:-}" ]]; then
        echo "this installation uses the $previous embedding backend (detected now: $detected); keeping $previous" >&2
        detected=$previous
        [[ "$previous" == cuda ]] && { cg_nvidia_probe || die "the $previous backend is no longer usable on this machine; EMBEDDING_REINDEX=1 to switch"; }
        [[ "$previous" == openvino ]] && { CG_RENDER_GID=$(cg_intel_render_gid) || die "the $previous backend is no longer usable on this machine; EMBEDDING_REINDEX=1 to switch"; }
        [[ "$previous" == native ]] && { [[ "$(uname -s)" == Darwin && "$(uname -m)" == arm64 ]] || die "the native (oMLX) backend is only available on macOS Apple Silicon; EMBEDDING_REINDEX=1 to switch to another backend"; }
      else
        die "this installation uses the $previous embedding backend; $detected serves other vectors: set EMBEDDING_REINDEX=1 and reindex every repository"
      fi
    fi
  fi
  BACKEND=$detected
  {
    echo "# generated by codegraph.sh: embedding backend of this installation"
    echo "EMBEDDING_BACKEND_IN_USE=$BACKEND"
    echo "CG_NVIDIA_MODE=${CG_NVIDIA_MODE:-}"
    echo "EMBEDDING_CDI_DEVICE=${EMBEDDING_CDI_DEVICE:-}"
    echo "EMBEDDING_GPU_UUID=${EMBEDDING_GPU_UUID:-}"
    echo "EMBEDDING_CUDA_VISIBLE_DEVICES=${EMBEDDING_CUDA_VISIBLE_DEVICES:-}"
    echo "RENDER_GID=${CG_RENDER_GID:-}"
    echo "OMLX_PORT=$OMLX_PORT"
    cg_backend_settings "$BACKEND"
  } > "$SECRET/backend.env"
  load_backend
}

wait_url() {  # url seconds [header]
  local i
  for ((i = 0; i < $2; i++)); do
    if curl -fsS -o /dev/null ${3:+-H "$3"} "$1" 2>/dev/null; then return 0; fi
    sleep 2
  done
  return 1
}

endpoints() {
  # shellcheck disable=SC1091
  source "$SECRET/.env"
  cat <<EOF

CodeGraph is running (images $CODEGRAPH_IMAGE_REPOSITORY/*:$CODEGRAPH_VERSION, $(cg_arch), embedding: $BACKEND)
  Web UI      http://${WEB_UI_BIND_ADDRESS:-127.0.0.1}:${WEB_UI_PORT:-8080}   (first access: ADMIN_BOOTSTRAP_TOKEN in secret/.env)
  Manager API http://${MANAGER_BIND_ADDRESS:-127.0.0.1}:${MANAGER_PORT:-8081}   (MANAGER_API_KEY in secret/.env)
  MCP         http://${MCP_BIND_ADDRESS:-127.0.0.1}:${MCP_HOST_PORT:-8090}/mcp  (header X-API-Key: MCP_PROXY_API_KEY in secret/.env)
EOF
  if [[ "$FIRST_START" == 1 ]]; then
    # first start only: bootstrap token (creates the administrator once) and MCP key (afterwards: secret/.env)
    cat <<EOF

First start (shown only now; both are saved in secret/.env):
  Web UI: create the administrator account with the bootstrap token
    ADMIN_BOOTSTRAP_TOKEN=$ADMIN_BOOTSTRAP_TOKEN
  MCP clients: send this header to http://${MCP_BIND_ADDRESS:-127.0.0.1}:${MCP_HOST_PORT:-8090}/mcp
    X-API-Key: $MCP_PROXY_API_KEY
EOF
  fi
}

up() {
  require_tools
  cg_arch >/dev/null || exit 1
  mkdir -p "$SECRET"; chmod 700 "$SECRET"
  ensure_install
  ensure_secrets
  choose_backend
  export DOCKER_SOCKET; DOCKER_SOCKET=$(docker_socket)
  echo "embedding backend: $BACKEND"
  if [[ "$BACKEND" == native ]]; then
    mkdir -p "$DATA"
    cg_omlx_up "$DATA" "$SECRET/embedding_api_key" "$OMLX_PORT" || die 'oMLX did not start'
  fi
  if (( LOCAL_BUILD )); then build_images; else compose --profile "$BACKEND" pull --quiet; fi
  compose --profile "$BACKEND" up -d --remove-orphans
  wait_url "http://${MANAGER_BIND_ADDRESS:-127.0.0.1}:${MANAGER_PORT:-8081}/api/v1/health" 150 || die 'manager not healthy: ./codegraph.sh logs manager-api'
  wait_url "http://${MCP_BIND_ADDRESS:-127.0.0.1}:${MCP_HOST_PORT:-8090}/ping" 150 || die 'MCP router not ready: ./codegraph.sh logs codegraph'
  if [[ "$BACKEND" == openvino ]]; then
    echo 'OpenVINO: the first start downloads and exports the model (several minutes); indexing waits for it'
  fi
  endpoints
}

down() {
  require_tools
  [[ -f "$SECRET/install.env" ]] || die 'not installed: ./codegraph.sh up'
  ensure_install
  load_backend || BACKEND=cpu
  export DOCKER_SOCKET; DOCKER_SOCKET=$(docker_socket)
  compose --profile cpu --profile cuda --profile openvino --profile native down --remove-orphans
  cg_omlx_down "$DATA"
}

status() {
  require_tools
  [[ -f "$SECRET/install.env" ]] || die 'not installed: ./codegraph.sh up'
  ensure_install
  load_backend || die 'not installed: ./codegraph.sh up'
  export DOCKER_SOCKET; DOCKER_SOCKET=$(docker_socket)
  echo "embedding backend: $BACKEND"
  [[ -f "$DATA/omlx.pid" ]] && kill -0 "$(cat "$DATA/omlx.pid")" 2>/dev/null && echo "oMLX pid $(cat "$DATA/omlx.pid")"
  compose --profile "$BACKEND" ps
  endpoints
}

logs() {
  require_tools
  [[ -f "$SECRET/install.env" ]] || die 'not installed: ./codegraph.sh up'
  ensure_install
  load_backend || die 'not installed: ./codegraph.sh up'
  export DOCKER_SOCKET; DOCKER_SOCKET=$(docker_socket)
  compose --profile "$BACKEND" logs --tail 200 "$@"
}

# sourced by the tests: functions only
[[ "${BASH_SOURCE[0]}" == "$0" ]] || return 0

case "${1:-}" in
  up) up ;;
  down) down ;;
  status) status ;;
  logs) shift; logs "$@" ;;
  *) echo 'Usage: ./codegraph.sh {up|down|status|logs [service]}' >&2; exit 2 ;;
esac
