# CodeGraph Evo

Code intelligence for AI agents: a semantic graph of your repositories, served over MCP, with a repository manager and
a web console.

CodeGraph Evo is a fork of [CodeGraph](https://github.com/codegraph-ai/codegraph) by Andrey Vasilevsky, started from
version 0.20.1 (commit `489ccf1612555510f8367e3e673181f6a1275fe4`). It is an independent project, not affiliated with
or endorsed by the original authors.

**[📖 Step-by-step manual](docs/MANUAL.md)** · **[📊 Benchmarks](docs/BENCHMARKS.md)** · [Install](deploy-public/README.md) ·
[Publish code without Git](#publish-code-without-git) · [Differences from the original](#differences-from-the-original)

![Console overview](assets/overview.png)

## Differences from the original

The original runs next to your editor or agent and indexes the current project. Evo turns the same engine into a
service: many repositories, kept up to date, behind one MCP address shared by all your agents.

| | CodeGraph 0.20.1 | CodeGraph Evo |
|---|---|---|
| Runs as | local process, started by the editor or the agent | set of containers, with one MCP address for every repository |
| Code comes from | local folder | GitHub, GitLab, or an upload **without Git** |
| Updates | file watcher | manual sync, webhook at every push, version history with restore |
| Management | editor settings | web console and API |
| Queries while indexing | same process that indexes | previous index stays in service until the new one is complete |
| **Semantic search** | yes: hybrid, keywords (BM25) and embeddings | same approach, improved: more vectors for long symbols, reuse of verified vectors, one answer that joins text, meaning and graph (`codegraph_explore`) |
| **Impact analysis** | yes: what may break if a symbol is changed, deleted or renamed | reworked: tells **proven** callers from **possible** ones and from **unresolved** calls, and says when the answer is incomplete |
| **Call resolution** | imports and names | dedicated rules for more than 30 languages, plus a type analysis that works out which object a method is called on |
| **Text search** | regular expressions over names, signatures and function bodies | also `codegraph_search_text`: text or regular expression over the full content of the indexed files, with pages and totals, telling "no match" from "search incomplete" |
| **Related tests** | tests that call the target, or in the same or nearby files | rewritten: also follows pytest fixtures, inherited `setUp` and Jest/Vitest cases, and says how each test is related |
| **Annotations and decorators** | no dedicated tool | `codegraph_find_by_annotation`: for example, every class marked `@Service` |
| **Origin of the answers** | not reported | index and commit each answer comes from, comparable with the commit you expect |
| Embeddings | in process, on CPU | separate service: CPU, NVIDIA, Intel GPU, Apple Metal |
| Agent memory | local store | PostgreSQL with pgvector |

> **Semantic search and impact analysis come from the original CodeGraph.** Evo does not introduce them: it extends
> them. For impact, the original tells you what might break; Evo also tells you how certain that is and what it could
> not verify. In both, impact analysis is static: calls decided only at run time can be missed.

### Added

- **Web console**: repositories, jobs, events, indexing progress with memory and CPU.
- **Manager**: API, job queue with retries, encrypted provider credentials, signed webhooks, allow list of the servers
  it may contact.
- **Isolated runtimes**: one reader per repository, and a builder that lives only while indexing.
- **Embedding services**: OpenAI-compatible, with reuse of the vectors already computed.
- **New MCP tools**: `codegraph_explore` (one call to understand an area or the effects of a change),
  `codegraph_search_text`, `codegraph_find_by_annotation`, `codegraph_get_index_status`,
  `codegraph_get_index_operation`.
- **[`codegraph-push`](codegraph-push)**: publishes a folder without Git.

### Changed in the engine

- Call resolution covers imports, inheritance, receiver types, macros and templates.
- The same question on the same index gives the same answer.
- Several vendored grammars accept more of the syntax found in real code; each lists its changes next to its sources.

More features are listed in the [manual](docs/MANUAL.md#what-else-evo-adds).

### When to use the original instead

- **You want one program on your machine.** Evo needs Docker, and more memory and disk.
- **You want the index to follow the files while you edit them.** The original watches them. Evo indexes what you
  publish: with a push, a sync or `codegraph-push`.
- **You work from the editor.** The VS Code and JetBrains extensions are not part of Evo, and neither is the npm
  package.

## Benchmarks

Tested with real questions on public repositories, such as *who calls this function?* or *which files are affected if I
rename it?*

- **1,040 of 1,043** common questions answered completely, in 39 languages
- **30,148 of 30,205** links between functions found, none contradicting the reference, in 5 languages

These repositories were also used to improve the engine, so results on other code may be lower. The questions, the queries,
the results by language and the limits: **[Benchmarks](docs/BENCHMARKS.md)**.

## Publish code without Git

No repository, no provider, no webhook: [`codegraph-push`](codegraph-push) publishes the folder you are in, including
changes you have not committed.

```bash
export MANAGER_API_KEY=...                       # from the settings file of your installation
export CODEGRAPH_MANAGER=http://127.0.0.1:8081   # default

cd /path/to/my-project
/path/to/codegraph-evo/codegraph-push my-project
```

Launch it again to update the project. It leaves out dependencies, build output and the usual secret files. Details in
the [manual](docs/MANUAL.md#7-publish-code-without-git).

## The console

| Repository | Indexing |
|---|---|
| ![Repository page](assets/repository.png) | ![Indexing progress](assets/indexing.png) |

The [manual](docs/MANUAL.md) explains every step with pictures: adding a repository, syncing, when to rebuild with or
without recomputing the embeddings, the allow list for GitLab, webhooks, and connecting an agent.

## Repository layout

| Directory | Content |
|---|---|
| [`codegraph-ai/`](codegraph-ai/README.md) | The engine (Rust): language parsers, semantic graph, memory, MCP/LSP server |
| `manager/` | Manager API, Git worker and runtime controller (Python, PostgreSQL with pgvector) |
| `web-ui/` | Web console (React, TypeScript) |
| `embedding-openvino/` | Embedding service for Intel GPUs |
| `scripts/` | Scripts used by the images and to start the stack |
| [`deploy-public/`](deploy-public/README.md) | Installation with one command |
| [`docs/MANUAL.md`](docs/MANUAL.md) | Manual |

Files changed by the fork carry a `Modified by` notice, new ones a `Created by` notice.

## Install

```bash
cd deploy-public
CODEGRAPH_VERSION=0.2.0 ./codegraph.sh up
```

> **Use version 0.2.0**, the current release on [Docker Hub](https://hub.docker.com/u/enzodandrea). Versions 0.1.x are
> older than the code of this repository.

It downloads the images, generates the secrets, chooses the embedding backend for your machine and prints the addresses
and the token for the first access. Without `CODEGRAPH_VERSION` it builds the images from the sources instead. Requires
Docker with Compose 2.27 or newer; see [`deploy-public/`](deploy-public/README.md).

## Build the engine

Requires stable Rust, Clang and CMake.

```bash
cd codegraph-ai
cargo build --locked --release -p codegraph-server --bin codegraph-server
```

## Run the full stack from source

Requires Docker with Compose 2.27 or newer. Create the secrets once; `.env` and `secrets/` are ignored by Git.

```bash
mkdir -m 700 secrets
openssl rand -base64 32 | tr -d '\n' > secrets/credentials_master_key
for name in mcp_api_key memory_service_key embedding_api_key; do openssl rand -hex 32 | tr -d '\n' > secrets/$name; done
chmod 644 secrets/*    # read by the containers' user; the directory stays private
cp .env.example .env
```

Replace every `GENERATE_*` value in `.env` with a random one, and set `MCP_PROXY_API_KEY` to the content of
`secrets/mcp_api_key`. Then:

```bash
docker compose -f docker-compose.yml -f compose.embedding.yaml --profile cpu up -d --build
```

The console is at http://127.0.0.1:8080 (first access with `ADMIN_BOOTSTRAP_TOKEN`), the MCP endpoint at
http://127.0.0.1:8090/mcp. For the other embedding
profiles (`cuda`, `openvino`, and `native` for Apple Silicon) use `scripts/start-embedding.sh up`, see the
[manual](docs/MANUAL.md#12-embedding-backends).

The database schema is created at the first start by a single Alembic revision (`manager/alembic/schema.sql`).

## License

[Apache-2.0](LICENSE); see also [NOTICE](NOTICE). The vendored tree-sitter grammars keep their own licenses, next to
their sources. The `jina-code-embeddings-0.5b` model used by some embedding profiles is CC-BY-NC-4.0 (non-commercial
use) and is downloaded separately.
