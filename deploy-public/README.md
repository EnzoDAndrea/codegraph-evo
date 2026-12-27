# CodeGraph Evo — installation

Starts CodeGraph Evo on a machine with Docker, with one command. The secrets of the installation are generated in
[`secret/`](secret/README.md).

How to use the console is in the [manual](../docs/MANUAL.md).

## Requirements

- Linux (amd64 or arm64), or macOS with Docker (Apple Silicon or Intel)
- Docker Engine with Docker Compose 2.27 or newer, and `curl`
- Access to Docker Hub, to the package registries used by the build and to Hugging Face (the embedding model is
  downloaded at the first start)

## Use

> **Use version 0.2.0**, the current release on Docker Hub: nothing to build. Versions 0.1.x are older than the code of
> this repository.

```bash
export CODEGRAPH_VERSION=0.2.0   # published images; without it, the images are built from the sources
./codegraph.sh up        # first start: generates the secrets, chooses the embedding, downloads the images, starts
./codegraph.sh status    # backend, services, addresses
./codegraph.sh logs manager-api
./codegraph.sh down      # stops everything (volumes and secrets are kept)
```

No configuration is needed. At the first start the script chooses, and saves in `secret/install.env`:

- the name of the Compose project: `codegraph`, or `codegraph-public` if another installation already uses it;
- free ports, starting from 8080, 8081 and 8090.

Default addresses, reachable only from the same machine unless you set the `*_BIND_ADDRESS` variables
(`./codegraph.sh status` shows the actual ones):

| Service | Address | Credential (in `secret/.env`) |
|---|---|---|
| Console | http://127.0.0.1:8080 | `ADMIN_BOOTSTRAP_TOKEN` at the first access (printed by the first `up`) |
| Manager API | http://127.0.0.1:8081 | `MANAGER_API_KEY` |
| MCP | http://127.0.0.1:8090/mcp | header `X-API-Key: <MCP_PROXY_API_KEY>` (printed by the first `up`) |

Settings such as `PROVIDER_ALLOWED_HOSTS` (needed for GitLab) go in `secret/.env`, one `NAME=value` per line. Run
`./codegraph.sh up` again to apply them.

## Images

**Recommended: the published images, version 0.2.0.** They are downloaded, not built:

```bash
CODEGRAPH_VERSION=0.2.0 ./codegraph.sh up
```

They are pulled from `docker.io/enzodandrea`, or from `CODEGRAPH_IMAGE_REPOSITORY`. Do not use versions 0.1.x: they are
older than the code of this repository. The OpenVINO image exists only for amd64, the others for amd64 and arm64.
Set the variable at every `up`: without it the images are built.

Without `CODEGRAPH_VERSION`, `up` **builds the images from the sources of this repository**, for the architecture of the
machine. The first build takes several minutes; later ones reuse what did not change. To update: `git pull`, then
`./codegraph.sh up`.

## Embedding backend

| Machine | Backend | Model |
|---|---|---|
| NVIDIA GPU usable by containers (driver with nvidia-container-toolkit, or CDI) | `cuda`: official vLLM image | jina-code-embeddings-0.5b |
| Intel GPU seen by OpenVINO (Linux amd64, `/dev/dri`) | `openvino` | jina-code-embeddings-0.5b, exported and checked at the first start |
| macOS on Apple Silicon | `native`: [oMLX](https://github.com/jundot/omlx) on the host, installed with Homebrew if missing | jina-code-embeddings-0.5b |
| any other | `cpu` | Jina Code V2 (ONNX) |

- `EMBEDDING_BACKEND=cuda|openvino|native|cpu ./codegraph.sh up` forces a backend. If the machine does not support it
  the script stops, without falling back to another.
- The backend chosen at the first start is kept, because another model produces different vectors. To change it set
  `EMBEDDING_REINDEX=1`, then reindex every repository.
- With several NVIDIA GPUs the script uses the one that does not drive the display and has more free memory.
  `EMBEDDING_GPU=<index|UUID>` or `EMBEDDING_CDI_DEVICE=<kind>=<name>` selects one.
- oMLX listens on `127.0.0.1:8765` (`OMLX_PORT`), with its settings and model in `data/omlx`. Your own `~/.omlx`
  configuration is not touched.
- jina-code-embeddings-0.5b is licensed CC-BY-NC-4.0, for non-commercial use only. It is downloaded by your machine
  and is not part of the images.
