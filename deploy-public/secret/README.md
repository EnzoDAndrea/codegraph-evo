# secret/

The secrets of this installation. `../codegraph.sh up` generates them at the first start and saves them here:

| File | Content |
|---|---|
| `.env` | `POSTGRES_PASSWORD`, `MANAGER_API_KEY`, `ADMIN_BOOTSTRAP_TOKEN`, `MCP_PROXY_API_KEY`, and the settings you add |
| `credentials_master_key` | key that encrypts the Git provider credentials in the database |
| `mcp_api_key` | same value as `MCP_PROXY_API_KEY`, read by the manager and the worker |
| `memory_service_key` | key of the memory service used by the runtimes |
| `embedding_api_key` | key of the embedding service |
| `backend.env` | embedding backend and GPU chosen for this machine (not secret) |
| `install.env` | Compose project name and ports chosen at the first start (not secret) |

- This `README.md` is the **only** file of the folder kept in the repository. `../.gitignore` excludes the others:
  never commit them or copy them into tickets, chats or logs.
- Existing secrets are **always reused**, never regenerated. The script generates only the missing ones, and refuses
  to do so for the PostgreSQL password and `credentials_master_key` when the database already exists, because a new
  value would make the data unreadable.
- Keep a private, encrypted backup of this folder: without `credentials_master_key` and `.env` the data of the
  installation cannot be recovered.
- The folder has mode `0700`, `.env` `0600`; the files mounted in the containers (uid 10001) `0644`.
