#!/usr/bin/env bash
# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.

set -euo pipefail
set -m

if [[ "${CODEGRAPH_QUERY_ROLE:-legacy}" == "router" ]]; then
  exec mcp-proxy --port "${MCP_PORT}" --server stream \
    --connectionTimeout "${MCP_CONNECTION_TIMEOUT}" --requestTimeout "${MCP_REQUEST_TIMEOUT}" \
    -- python3 /opt/codegraph/repository_gateway.pyc --registry "${CODEGRAPH_RUNTIME_REGISTRY:?Set private runtime registry}"
fi

# reader/proxy and quiescent builder have separate lifecycles.
if [[ "${CODEGRAPH_QUERY_ROLE:-legacy}" == "builder" ]]; then
  exec python3 /opt/codegraph/query_builder.pyc
fi
if [[ "${CODEGRAPH_QUERY_ROLE:-legacy}" == "reader" ]]; then
  exec mcp-proxy --port "${MCP_PORT}" --server stream \
    --connectionTimeout "${MCP_CONNECTION_TIMEOUT}" --requestTimeout "${MCP_REQUEST_TIMEOUT}" \
    -- python3 /opt/codegraph/query_reader.pyc
fi

SERVER_PID=""
LAST_REINDEX_GENERATION=""
QUIESCE_REQUEST="/signals/quiesce-request"
QUIESCE_ACK="/signals/quiesce-ack"
CODEGRAPH_WORKSPACE="${CODEGRAPH_WORKSPACE:-/projects}"
CODEGRAPH_QUIESCE_TIMEOUT_SECONDS="${CODEGRAPH_QUIESCE_TIMEOUT_SECONDS:-60}"
export CODEGRAPH_MANAGED_INDEX=true

if [[ "${CODEGRAPH_PUBLISH_LOCK_FD:-}" != "3" ]]; then
  exec node - "${BASH_SOURCE[0]}" "${CODEGRAPH_WORKSPACE}" <<'NODE'
const fs = require('node:fs');
const { spawn } = require('node:child_process');
let descriptor;
try {
  const path = `${process.argv[3]}/.publish.lock`;
  try {
    descriptor = fs.openSync(path, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW);
  } catch (error) {
    if (error.code !== 'ENOENT') throw error;
    descriptor = fs.openSync(path,
      fs.constants.O_CREAT | fs.constants.O_RDWR | fs.constants.O_NOFOLLOW, 0o600);
  }
} catch {
  console.error('INDEX_LOCK_UNAVAILABLE');
  process.exit(1);
}
const child = spawn('/bin/bash', [process.argv[2]], {
  stdio: ['ignore', 'inherit', 'inherit', descriptor],
  env: { ...process.env, CODEGRAPH_PUBLISH_LOCK_FD: '3' },
});
fs.closeSync(descriptor);
for (const signal of ['SIGTERM', 'SIGINT']) {
  process.on(signal, () => child.kill(signal));
}
child.on('error', () => {
  console.error('INDEX_SUPERVISOR_UNAVAILABLE');
  process.exit(1);
});
child.on('exit', code => process.exit(code ?? 1));
NODE
fi

read_quiesce_request() {
  cat "${QUIESCE_REQUEST}" 2>/dev/null || true
}

write_quiesce_ack() {
  local request_id="$1"
  local temporary="/signals/.quiesce-ack-${request_id}.tmp"
  printf '%s' "${request_id}" > "${temporary}"
  mv -f "${temporary}" "${QUIESCE_ACK}"
}

stop_server() {
  if [[ -z "${SERVER_PID}" ]]; then
    return
  fi

  flock --exclusive 3
  if kill -0 -- "-${SERVER_PID}" 2>/dev/null; then
    kill -TERM -- "-${SERVER_PID}" 2>/dev/null || true
    local deadline=$((SECONDS + CODEGRAPH_QUIESCE_TIMEOUT_SECONDS))
    while kill -0 -- "-${SERVER_PID}" 2>/dev/null && (( SECONDS < deadline )); do
      sleep 0.2
    done
    if kill -0 -- "-${SERVER_PID}" 2>/dev/null; then
      kill -KILL -- "-${SERVER_PID}" 2>/dev/null || true
    fi
  fi

  wait "${SERVER_PID}" 2>/dev/null || true
  while kill -0 -- "-${SERVER_PID}" 2>/dev/null; do
    sleep 0.2
  done
  SERVER_PID=""
  flock --unlock 3
}

handle_quiesce_request() {
  local request_id="$1"
  stop_server

  if [[ "$(read_quiesce_request)" == "${request_id}" ]]; then
    write_quiesce_ack "${request_id}"
    echo "CodeGraph quiesced for request ${request_id}"
  fi

  while [[ "$(read_quiesce_request)" == "${request_id}" ]]; do
    sleep 0.2
  done
}

shutdown() {
  stop_server
  exit 0
}

trap shutdown TERM INT

while true; do
  CURRENT_QUIESCE_REQUEST="$(read_quiesce_request)"
  if [[ -n "${CURRENT_QUIESCE_REQUEST}" ]]; then
    if [[ "${CURRENT_QUIESCE_REQUEST}" =~ ^[a-f0-9]{32}$ ]]; then
      handle_quiesce_request "${CURRENT_QUIESCE_REQUEST}"
    else
      stop_server
      echo "Invalid CodeGraph quiesce request; remaining stopped."
      sleep 1
    fi
    continue
  fi

  if [[ -f /signals/reindex ]]; then
    LAST_REINDEX_GENERATION="$(cat /signals/reindex 2>/dev/null || true)"
  fi

  echo "Starting CodeGraph"
  echo "Workspace : ${CODEGRAPH_WORKSPACE}"
  echo "Embedding : ${EMBEDDING_MODEL}"
  echo "Profile   : ${CODEGRAPH_PROFILE}"
  echo "Max files : ${MAX_FILES}"

  CODEGRAPH_ARGS=(
    --workspace "${CODEGRAPH_WORKSPACE}"
    --embedding-model "${EMBEDDING_MODEL}"
    --profile "${CODEGRAPH_PROFILE}"
    --max-files "${MAX_FILES}"
  )
  if [[ "${CODEGRAPH_GRAPH_ONLY:-false}" == "true" ]]; then
    CODEGRAPH_ARGS+=(--graph-only)
  fi

  mcp-proxy \
    --port "${MCP_PORT}" \
    --server stream \
    --connectionTimeout "${MCP_CONNECTION_TIMEOUT}" \
    --requestTimeout "${MCP_REQUEST_TIMEOUT}" \
    -- \
    codegraph-mcp "${CODEGRAPH_ARGS[@]}" 3>&- &

  SERVER_PID=$!
  RELOAD=0

  while kill -0 "${SERVER_PID}" 2>/dev/null; do
    CURRENT_QUIESCE_REQUEST="$(read_quiesce_request)"
    if [[ -n "${CURRENT_QUIESCE_REQUEST}" ]]; then
      break
    fi

    CURRENT_REINDEX_GENERATION="$(cat /signals/reindex 2>/dev/null || true)"
    if [[ -n "${CURRENT_REINDEX_GENERATION}" && "${CURRENT_REINDEX_GENERATION}" != "${LAST_REINDEX_GENERATION}" ]]; then
      LAST_REINDEX_GENERATION="${CURRENT_REINDEX_GENERATION}"
      RELOAD=1
      stop_server
      break
    fi
    sleep 2
  done

  CURRENT_QUIESCE_REQUEST="$(read_quiesce_request)"
  if [[ -n "${CURRENT_QUIESCE_REQUEST}" ]]; then
    continue
  fi

  if [[ "${RELOAD}" -eq 0 ]]; then
    echo "CodeGraph exited unexpectedly."
    wait "${SERVER_PID}" || true
    exit 1
  fi

  sleep 2
done
