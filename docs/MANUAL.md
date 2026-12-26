# CodeGraph Evo — Step-by-step manual

[← Back to the README](../README.md)

This guide assumes no previous knowledge. The numbers in the text match the red numbers in the pictures.

**I want to…**

| | Go to |
|---|---|
| sign in for the first time | [3. First access](#3-first-access) |
| add a public GitHub repository | [4. Add your first repository](#4-add-your-first-repository) |
| update the code | [5. Launch a sync](#5-launch-a-sync) |
| know whether to press *Reindex* or *Rebuild*, with or without embeddings | [6. Reindex or rebuild?](#6-reindex-or-rebuild) |
| **publish a folder without Git** | [7. Publish code without Git](#7-publish-code-without-git) |
| add a private GitHub or GitLab repository | [8. Private repositories](#8-private-repositories-github-and-gitlab) |
| solve `PROVIDER_HOST_NOT_ALLOWED` | [9. The allow list](#9-the-allow-list-provider_host_not_allowed) |
| update automatically at every push | [10. Webhook](#10-automatic-sync-with-a-webhook) |
| ask questions from an AI agent | [11. Connect an AI agent](#11-connect-an-ai-agent-over-mcp) |

## 1. The idea in one minute

1. You give CodeGraph some code: a **Git repository**, or a **folder** you upload.
2. **Sync** (or the upload) copies the code into CodeGraph. This is a *job*.
3. CodeGraph then **indexes** it by itself: it builds the *graph* (who calls what) and the *embeddings* (numbers that
   let you search by meaning instead of by exact name).
4. Your AI agent asks questions through one address, over MCP.

While new code is being indexed, questions are still answered from the previous index.

## 2. Installation

| Way | When | Instructions |
|---|---|---|
| **`codegraph.sh`** (recommended) | One command: builds, generates the secrets, chooses the embedding | [`deploy-public/README.md`](../deploy-public/README.md) |
| Compose from the main folder | To control every step yourself | [README, "Run the full stack from source"](../README.md#run-the-full-stack-from-source) |

Default addresses, reachable only from the same machine:

| Service | Address | Credential |
|---|---|---|
| Console | http://127.0.0.1:8080 | administrator account |
| Manager API | http://127.0.0.1:8081 | `X-API-Key: <MANAGER_API_KEY>` |
| MCP | http://127.0.0.1:8090/mcp | `X-API-Key: <MCP_PROXY_API_KEY>` |

### Where the settings are

The **Settings** page of the console only *shows* values. To change one, edit a text file on the machine where
CodeGraph runs:

| Installation | File to edit | Command that applies the change |
|---|---|---|
| `codegraph.sh` | `deploy-public/secret/.env` | `./codegraph.sh up`, from `deploy-public/` |
| Compose from the main folder | `.env`, in the main folder of the repository | the same command used to start (`scripts/start-embedding.sh up` or `docker compose … up -d`) |

If the line is not in the file, add it. A plain restart (`docker compose restart`) does **not** apply changes.

## 3. First access

Open http://127.0.0.1:8080 and choose **Set up the administrator**.

<img src="../assets/manual/first-access.png" width="760" alt="Form that creates the administrator">

1. **Bootstrap token**: the value of `ADMIN_BOOTSTRAP_TOKEN` in the settings file. It works only once.
2. **Username**: at least 3 characters.
3. **Password**: at least 12 characters.
4. Press **Create account**, then sign in.

## 4. Add your first repository

Start with a public GitHub repository: it needs no token.

**Step 1.** Open **Repositories** (1) and press **New repository** (2).

<img src="../assets/manual/add-1.png" width="760" alt="Repositories page">

**Step 2.** Fill in the form. For `https://github.com/pallets/itsdangerous`:

<img src="../assets/manual/add-2.png" width="760" alt="New repository form">

| | Field | What to write | Example |
|---|---|---|---|
| 1 | Project name | A short name without spaces. It identifies the project | `itsdangerous` |
| 2 | Display name | The name shown on screen | `ItsDangerous` |
| 3 | Provider | **GitHub public** for a public repository | `GitHub public` |
| 4 | Repository URL | The address in the browser. Never put a token in it | `https://github.com/pallets/itsdangerous` |
| 5 | Owner / group | The part of the address before the last `/` | `pallets` |
| 6 | Repository | The last part of the address | `itsdangerous` |
| 7 | Target branch | The branch to follow, often `main` or `master` | `main` |

Press **Create repository** (8).

**Step 3.** The repository is in the list as `NOT_SYNCED`: CodeGraph knows its address but has no code yet. Click its
name (1).

<img src="../assets/manual/add-3.png" width="760" alt="The new repository in the list">

## 5. Launch a sync

**Step 1.** In the repository page press **Sync** (1).

<img src="../assets/manual/sync-1.png" width="760" alt="Sync button in the repository page">

**Step 2.** Open **Jobs** and click the first row to follow it.

<img src="../assets/manual/sync-3.png" width="760" alt="Details of the sync job">

- `QUEUED` or `RUNNING`: wait. `PUBLISHED`: the code has arrived and indexing is starting.
- `FAILED`: read **Diagnostics** on the same page, then see [Troubleshooting](#15-troubleshooting).

**Step 3.** Go back to the repository and scroll to **Index**. When it says **Index can be queried: Yes** and
**Up to date**, you can ask questions.

To update the code later, press **Sync** again. Indexing always starts by itself: you do **not** need to press
*Reindex* or *Rebuild* after a sync.

**Go back to an earlier version**: under **Version history** press **Restore** next to a commit.

## 6. Reindex or rebuild?

After a sync, normally neither. The two buttons, in the **Index** section, are for special cases.

<img src="../assets/manual/index-1.png" width="760" alt="Reindex and Rebuild buttons">

| | **Reindex** (1) | **Rebuild** (2), box *not* ticked | **Rebuild**, box **ticked** |
|---|---|---|---|
| Graph (who calls what) | updated only where files changed | rebuilt from zero | rebuilt from zero |
| Embeddings (search by meaning) | only new or changed text is computed | **reused** when text and model are the same; only the missing ones are computed | **all computed again** |
| Time | shortest | short | longest: up to hours on large repositories |
| Example: 22 files, 419 vectors, Mac with Metal | 0.7 s | 0.9 s | 4.3 s |
| Use it when | an indexing was interrupted | results look wrong or incomplete, or CodeGraph was updated | you suspect that the embeddings themselves are wrong |

Try them from left to right: if one solves the problem, you do not need the next.

**Rebuild reusing the embeddings (recommended).** Leave the box empty (1) and press **Start repository rebuild** (2).

<img src="../assets/manual/rebuild-reuse.png" width="480" alt="Rebuild that reuses the embeddings">

**Rebuild with the embeddings from scratch.** Tick **Also recompute the embeddings from scratch** (1), then start (2).

<img src="../assets/manual/rebuild-recompute.png" width="480" alt="Rebuild that recomputes the embeddings">

In both cases the result contains the embeddings: the box decides only whether they are *reused* or *recomputed*. If
you switch to another embedding model, the old vectors cannot be reused, so they are computed again anyway.

**Repository index jobs** shows what was run and how it ended:

<img src="../assets/manual/index-jobs.png" width="760" alt="History of the index jobs">

**Leave files out of the index.** Add a file named `.codegraphignore` in the main folder of your repository, with one
name, path or folder (ending in `/`) per line. Lines starting with `#` are comments. Exceptions with `!` and patterns
starting with `/` are not supported. Excluded files can still appear in full-text search.

## 7. Publish code without Git

[`codegraph-push`](../codegraph-push) sends **the folder you are in**, exactly as it is on disk. No Git repository,
no provider, no token, no webhook: only Bash, `tar` and `curl`. Use it for code that is not in Git, for changes you
have not committed, or when CodeGraph cannot reach your Git server.

```bash
# 1. The key: the value of MANAGER_API_KEY in the settings file (section 2)
export MANAGER_API_KEY=...

# 2. Only if CodeGraph runs on another machine (this is the default)
export CODEGRAPH_MANAGER=http://127.0.0.1:8081

# 3. Go to the folder to publish and launch the script, with a name for the project
cd /path/to/my-project
/path/to/codegraph-evo/codegraph-push my-project
```

```text
Project: my-project
Source:  /path/to/my-project
Manager: http://127.0.0.1:8081
Archive: 152K
{"status":"uploaded","project":"my-project",…,"reindexRequested":true}
Published: my-project (indexing continues in the background, see the console)
```

The project appears in **Repositories** with provider **Manual**:

<img src="../assets/manual/manual-project.png" width="760" alt="A project published without Git">

- **To update it, launch the same command again.** The new content replaces the old one.
- It has no **Sync** button: there is no Git server to read from.
- The script leaves out `.git`, dependencies, build output, logs and the usual secret files (`.env`, `secrets`,
  `*.pem`, `*.key`). If your project keeps secrets elsewhere, move them out first.

From a script or a CI job, the same operation is one call (`.tar`, `.tar.gz`, `.tgz` or `.zip`):

```bash
curl --fail-with-body -X PUT -H "X-API-Key: $MANAGER_API_KEY" \
  -F "archive=@my-project.tar.gz" http://127.0.0.1:8081/api/v1/projects/my-project
```

## 8. Private repositories: GitHub and GitLab

**Step 1. Create a token** on the site of your provider:

| Provider | Kind of token | Permissions |
|---|---|---|
| GitHub | Fine-grained personal access token, limited to the repository | *Contents: read*. For webhooks also *Webhooks: read and write* |
| GitLab | Personal or project access token | Scopes `api` and `read_repository`. For webhooks also the *Maintainer* role |

**Step 2. GitLab only: put its address in the allow list**, as explained in [section 9](#9-the-allow-list-provider_host_not_allowed).

**Step 3. Add the repository** as in section 4, choosing the right provider (1) and address (2). For
`https://gitlab.com/my-group/my-project` the group (3) is `my-group` and the repository (4) is `my-project`.

<img src="../assets/manual/gitlab-1.png" width="760" alt="Form for a GitLab repository">

**Step 4. Save the token.** In the repository page, under **Provider credential**, choose the type (1), paste the
token (2) and press **Save credential** (3). It is stored encrypted and never shown again. To replace it, paste a new
one.

<img src="../assets/manual/gitlab-credential.png" width="480" alt="Provider credential">

**Step 5.** Press **Sync**.

## 9. The allow list: `PROVIDER_HOST_NOT_ALLOWED`

For safety CodeGraph connects only to `github.com` and to the servers you list. **Every GitLab server must be listed,
even `gitlab.com`**, and so must every GitHub Enterprise server. If it is missing, **Sync** answers:

<img src="../assets/manual/gitlab-blocked.png" width="760" alt="Error: the repository's host is not in the allowed list">

> **Where is this setting?** `PROVIDER_HOST_NOT_ALLOWED` is the name of the *error*. The *setting* is called
> **`PROVIDER_ALLOWED_HOSTS`** and is **not in the console**: it is a line in a text file on the machine where
> CodeGraph runs.
>
> - Installed with `codegraph.sh`: **`deploy-public/secret/.env`**. The line is not there after the installation: add it.
> - Started with Compose from the main folder: **`.env`** in the main folder of the repository. The line is already there, empty.

**Step 1.** Open that file and write the server name, without `https://` and without a path. Separate several names
with commas:

```dotenv
PROVIDER_ALLOWED_HOSTS=gitlab.com,gitlab.example.com
```

**Step 2.** Only if your GitLab is inside a private network, add the network it is in:

```dotenv
PROVIDER_ALLOWED_NETWORKS=192.0.2.0/24
```

**Step 3.** Apply the change:

```bash
# installed with codegraph.sh, from deploy-public/
./codegraph.sh up

# Compose from the main folder: the command you used to start, that is
CODEGRAPH_EMBEDDING_KEY_FILE=$PWD/secrets/embedding_api_key scripts/start-embedding.sh up
# or, if you started with Compose directly
docker compose -f docker-compose.yml -f compose.embedding.yaml --profile cpu up -d
```

**Step 4.** Press **Sync** again.

The server must answer over HTTPS on port 443, with a certificate the containers trust, and be written as a name, not
as an IP address.

## 10. Automatic sync with a webhook

With a webhook your provider tells CodeGraph that there is a new push, and the sync starts by itself. Not available
for *GitHub public* and, in this version, for GitHub Enterprise: use **Sync** there.

**Step 1. Make CodeGraph reachable.** The provider must be able to open a public HTTPS address of yours. Put a reverse
proxy in front of the console and expose **only** `/webhooks/`. With Caddy, which also obtains the certificate:

```caddyfile
codegraph.example.com {
    handle /webhooks/* {
        reverse_proxy 127.0.0.1:8080
    }
    handle {
        respond 404
    }
}
```

Never expose the manager API, MCP or the database for this purpose.

**Step 2. Tell CodeGraph its public address**, in the same file as section 9, then apply the change in the same way:

```dotenv
WEBHOOK_PUBLIC_BASE_URL=https://codegraph.example.com
```

**Step 3. Create the webhook.** In the repository page, with the credential already saved, press **Create webhook**:

<img src="../assets/manual/webhook-1.png" width="760" alt="Create webhook">

**Step 4. Register it.** Press **Register**: CodeGraph creates it on GitHub or GitLab, with its secret.

<img src="../assets/manual/webhook-2.png" width="760" alt="Register the webhook">

**Step 5. Turn it on.** CodeGraph registers webhooks **switched off**. On the site of the provider:

- **GitLab**: *Settings → Webhooks → Edit*, tick **Push events**, save.
- **GitHub**: *Settings → Webhooks → Edit*, tick **Active**, save.

Leave address and secret as they are.

**Step 6. Try it.** Push to the target branch, then look at **Events** and **Jobs**.

Good to know:

- **Check** is for a webhook still switched off. Once it is on, **Check** reports a failure even if everything works:
  look at **Events** instead.
- **Rotate secret** switches the webhook off again: repeat step 5.
- `NEEDS_RECONCILIATION`: the answer of the provider was lost. Press **Reconcile**.
- Pushes to other branches are ignored on purpose.
- A GitLab server in your own network may refuse to call local addresses: its administrator must allow it.

## 11. Connect an AI agent over MCP

Claude Code:

```bash
claude mcp add --transport http codegraph http://127.0.0.1:8090/mcp --header "X-API-Key: <MCP_PROXY_API_KEY>"
```

Clients configured with JSON:

```json
{
  "mcpServers": {
    "codegraph": {
      "type": "http",
      "url": "http://127.0.0.1:8090/mcp",
      "headers": { "X-API-Key": "<MCP_PROXY_API_KEY>" }
    }
  }
}
```

The tools take a `repositoryId`: it is the identifier at the end of the address of the repository page in the console.
Tell it to the agent, for example in the instructions file of the project.

| Goal | Tool |
|---|---|
| Understand an area of the code, or the effects of a change | `codegraph_explore` |
| Find a symbol by name or by description | `codegraph_symbol_search` |
| Find any text: messages, keys, comments | `codegraph_search_text` |
| Callers and callees | `codegraph_get_callers`, `codegraph_get_callees` |
| Effects of changing a symbol | `codegraph_analyze_impact` |
| Tests related to a function | `codegraph_find_related_tests` |

Search works best with queries in English. The graph is static evidence: read the unresolved calls and the
completeness fields of the answers before concluding that something is unused. Details in the
[tool calling guide](../codegraph-ai/docs/tool-calling-guide.md).

### What else Evo adds

- **Search filters**: by path, language and category of file, in symbol, pattern and text search.
- **Exact names first**: `full dispatch request` also finds `full_dispatch_request` and `fullDispatchRequest`.
- **Language chosen from the content**: scripts without an extension are recognized, and the `linguist` language overrides of
  `.gitattributes` are respected.
- **Protocol Buffers**: the types that `protoc` would generate are read from the `.proto` files, even if the generated
  code is not in the repository. They help to resolve your own calls; the generated classes are not added to the graph.
- **Lasting agent memories**: links between memories and code survive a new indexing.

## 12. Embedding backends

| Profile | Runs on | Model |
|---|---|---|
| `native` | macOS on Apple Silicon: oMLX on the host, GPU through Metal | jina-code-embeddings-0.5b |
| `cuda` | NVIDIA GPU: vLLM in a container | jina-code-embeddings-0.5b |
| `openvino` | Intel GPU, Linux amd64: container | jina-code-embeddings-0.5b |
| `cpu` | any machine: container | Jina Code V2 |

`deploy-public/codegraph.sh up` chooses the profile for the machine. With Compose from the main folder, this does the
same:

```bash
CODEGRAPH_EMBEDDING_KEY_FILE=$PWD/secrets/embedding_api_key scripts/start-embedding.sh up
```

Containers cannot use Metal: on a Mac the script starts oMLX on the host, installing it with Homebrew
if it is missing, and keeps its settings apart from your own.

Different models produce different vectors: after changing profile, rebuild every repository. The scripts refuse a
change unless `EMBEDDING_REINDEX=1` is set. `jina-code-embeddings-0.5b` is licensed CC-BY-NC-4.0, for non-commercial
use only.

## 13. Configuration reference

These variables go in the settings file described in [section 2](#where-the-settings-are).

| Variable | Default | Meaning |
|---|---|---|
| `PROVIDER_ALLOWED_HOSTS` | empty | GitLab and GitHub Enterprise hosts, separated by commas |
| `PROVIDER_ALLOWED_NETWORKS` | empty | Private networks those hosts may resolve to (CIDR) |
| `WEBHOOK_PUBLIC_BASE_URL` | empty | Public HTTPS address used to build webhook addresses |
| `TRUSTED_PROXY_NETWORKS` | empty | Reverse proxies whose forwarded headers are trusted |
| `WEB_UI_PORT`, `MANAGER_PORT`, `MCP_HOST_PORT` | 8080, 8081, 8090 | Published ports |
| `RUNTIME_MAX` | 4 | Repositories that can have a reader |
| `RUNTIME_READER_MEMORY`, `RUNTIME_BUILDER_MEMORY` | 10Gi, 12Gi | Memory limits of the two containers |
| `RUNTIME_CAPACITY_MEMORY_GIB`, `RUNTIME_CAPACITY_CPU`, `RUNTIME_CAPACITY_STORAGE_GIB` | 100, 24, 500 | Resources given to the runtimes |
| `MAX_ACTIVE_BUILDERS` | 1 | Repositories indexed at the same time |
| `MAX_UPLOAD_SIZE_MB` | 40960 | Largest archive accepted by a manual upload |
| `RETENTION_DAYS` | 90 | How long events and jobs are kept |

**Set the capacity to what your machine really has**: the values are declared, not measured. The runtime controller
does not start (`RUNTIME_CAPACITY_INSUFFICIENT`) when they are lower than what `RUNTIME_MAX` needs. Memory needed:
`RUNTIME_MAX` × reader + 1 builder + 1 GiB. Storage: `RUNTIME_MAX` × 20 + 5 GiB. With 32 GiB for Docker, for example,
use `RUNTIME_MAX=1` and `RUNTIME_CAPACITY_MEMORY_GIB=32`.

## 14. Backup and updates

- Back up the PostgreSQL database **and** the secrets directory, in separate and protected places. Without
  `credentials_master_key` the provider tokens in the database cannot be read.
- Published code and indexes are in Docker volumes and can be rebuilt from the sources.
- The database schema is created at the first start; `docker compose down` keeps the volumes, `down -v` deletes them.

## 15. Troubleshooting

| What you see | What to do |
|---|---|
| `PROVIDER_HOST_NOT_ALLOWED`, or "host is not in the allowed list" | Add the server to `PROVIDER_ALLOWED_HOSTS` ([section 9](#9-the-allow-list-provider_host_not_allowed)) |
| The server is listed but there is still a provider error | It is in a private network: set `PROVIDER_ALLOWED_NETWORKS` too |
| I changed the file and nothing happened | Apply it with the command of [section 2](#where-the-settings-are); a restart is not enough |
| `PROVIDER_CREDENTIAL_REQUIRED` | Save a token in the repository page |
| `WEBHOOK_BASE_UNAVAILABLE` | `WEBHOOK_PUBLIC_BASE_URL` is empty, not HTTPS or contains a path |
| The webhook is registered but nothing arrives | Turn it on at the provider (section 10, step 5) |
| Event ignored with `BRANCH_MISMATCH` | The push was on a branch other than the target one |
| `RUNTIME_CAPACITY_INSUFFICIENT` in the log of `runtime-controller` | Lower `RUNTIME_MAX` or raise the declared capacity (section 13) |
| `WORKSPACE_LIMIT_EXCEEDED` | The code exceeds the limits shown in **Settings** |
| The job succeeded but searches find nothing new | Indexing is still running: see **Index** in the repository page |
