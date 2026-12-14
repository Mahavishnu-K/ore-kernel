# Manifest Reference

> The AppManifest is Ore's permission contract. Every agent must have one.

## Overview

An AppManifest is a `.toml` file in the `manifests/` directory that declares what an agent is allowed to do. Ore enforces these permissions in the kernel, not in the application. No manifest = no access.

Generate one interactively:

```bash
ore manifest my_agent
```

**Schema:** [`ore-common/src/manifest.rs`](../ore-common/src/manifest.rs) · **Loader:** [`ore-core/src/registry.rs`](../ore-core/src/registry.rs)

Manifests are loaded **once, at boot**. Restart the kernel after adding or editing one.

---

## Full Schema

```toml
# Required fields
app_id = "my_agent"
description = "My agent description"
version = "1.0.0"

# ─── Privacy ─────────────────────────────────────
[privacy]
enforce_pii_redaction = true          # Run the DLP redactor on prompts before inference

# ─── Resources ───────────────────────────────────
[resources]
allowed_models = ["llama3.2:1b", "qwen2.5:0.5b"]   # or ["*"] for any installed model
max_tokens_per_minute = 10000         # Rate limit enforced by the kernel
gpu_priority = "normal"               # "low", "normal", "high" (not yet used by the scheduler)
json_history = true                   # Keep chat history as JSON (required for paging)
stateful_paging = true                # Page the KV cache to SSD between turns

# ─── Memory Limits ───────────────────────────────
[memory_limits]
max_json_tokens = 8192                # Max conversational context tokens before compaction
max_kv_cache_mb = 1024                # Size limit for the frozen KV cache
auto_summarize_on_cap = true          # Summarize history when limits are hit

# ─── File System ─────────────────────────────────
[file_system]
allowed_read_paths = ["/home/user/projects"]   # Directories only
allowed_write_paths = []

# ─── Network ─────────────────────────────────────
[network]
network_enabled = true
allow_localhost_access = false

[[network.rules]]
domain = "api.github.com"              # Exact host match, or "*"
allowed_methods = ["GET", "POST"]      # Specific HTTP verbs, or ["*"]
allowed_paths = ["/repos*"]            # "*", a "/prefix*", or an exact path (and below)
# Optional: headers the kernel adds on the host side. The secret never enters the sandbox.
inject_headers = { Authorization = "Bearer ${ORE_SECRET_GITHUB}" }

# ─── Execution ───────────────────────────────────
[execution]
can_execute_shell = false             # ⚠️ High risk: flagged as UNSAFE
can_execute_wasm = true
is_coding_agent = false               # Let code/SQL text pass the injection firewall
allowed_tools = ["file_search", "git_commit"] # Use ["*"] to allow all tools
allowed_language_runtimes = ["python", "js"]  # Use ["*"] to allow all runtimes
max_cpu_instructions = 5000000000     # Fuel limit (default: 5 billion instructions)

# ─── IPC ─────────────────────────────────────────
[ipc]
allowed_agent_targets = ["writer_agent"]     # Tier 1: Direct messaging
allowed_semantic_pipes = ["rust_docs"]       # Tier 2: Semantic memory access
semantic_persistence = true                  # Freeze semantic pipes to SSD
allow_time_decay = false                     # Older memories lose relevance in search

# ─── RAG / Cognitive MMU ─────────────────────────
[rag]
auto_rag = false                  # Ground /infer and /run with retrieved context
enable_hybrid = true              # BM25 + dense search fused with RRF
enable_hyde = false               # Retrieve with a hypothetical answer
confidence_threshold = 0.70       # Below this, run the CRAG fallback tool
crag_fallback_tool = "web_search" # WASM tool for live knowledge (must be in allowed_tools)
vector_mode = "auto"              # "auto" | "hot_simd" | "sq8_nvme" | "pq_recompute"
max_hot_chunks = 10000            # Mode A size before migrating to Mode C

# ─── RPC Limits (ORE-RPC) ────────────────────────
[rpc_limits]
max_rpc_calls_per_second = 1000         # Token-bucket rate limit on RPC calls
max_rpc_bandwidth_mb_per_second = 500   # Max RPC payload bandwidth (MB/s)
max_concurrent_processes = "auto"       # "auto" (host CPU count) or positive integer
actor_idle_ttl_secs = 300               # Idle Stateful Actor GC TTL (0 = pinned forever)
```

---

## Field Reference

**Defaults:** every section (`[privacy]`, `[resources]`, …) can be left out entirely, and then gets the defaults below. If you **do** write a section, the fields marked **required in section** must be present, or the manifest fails to parse.

### Root Fields

| Field | Type | Required | Description |
|---|---|---|---|
| `app_id` | string | ✅ | Unique identifier for this agent. Must not be empty |
| `description` | string | ✅ | Human-readable description |
| `version` | string | ✅ | Version string |

### `[privacy]`

| Field | Type | Default | Description |
|---|---|---|---|
| `enforce_pii_redaction` | bool | `false` · required in section | When `true`, the firewall redacts emails, phone numbers, SSNs, card numbers, IBANs, API keys, private keys, and internal IPs from prompts. See [Context Firewall](./kernel-internals/context-firewall.md) |

### `[resources]`

| Field | Type | Default | Description |
|---|---|---|---|
| `allowed_models` | string[] | `[]` · required in section | Models this agent may run. `/run` rejects any other model with `403`. `"*"` allows every installed model. `:` and `-` match each other (`qwen2.5:0.5b` = `qwen2.5-0.5b`). `/infer` and `/compact` use the first entry that isn't `"*"` |
| `max_tokens_per_minute` | u32 | `10000` · required in section | Rate limit per 60-second window. Must not be `0`. `/run` and `/infer` each charge a flat 1,000 tokens per request |
| `gpu_priority` | string | `"normal"` · required in section | `"low"`, `"normal"`, or `"high"`. Shown in dashboards; not yet used by the scheduler |
| `json_history` | bool | `true` | Keep chat history as JSON text. Required for paging and compaction |
| `stateful_paging` | bool | `false` | Page the agent's physical KV cache to SSD between turns and restore it on the next request |

### `[memory_limits]`

| Field | Type | Default | Description |
|---|---|---|---|
| `max_json_tokens` | u32 | `8192` · required in section | Maximum conversational context, in tokens, before compaction |
| `max_kv_cache_mb` | u32 | `1024` · required in section | Size limit for the agent's frozen KV cache, in MB |
| `auto_summarize_on_cap` | bool | `true` · required in section | Summarize the history when a limit is reached |

### `[file_system]`

| Field | Type | Default | Description |
|---|---|---|---|
| `allowed_read_paths` | string[] | `[]` · required in section | Host **directories** mounted read-only into the sandbox under `/workspace` |
| `allowed_write_paths` | string[] | `[]` · required in section | Host **directories** mounted read-write under `/workspace` |

WASI can only mount directories, not individual files.

### `[network]`

| Field | Type | Default | Description |
|---|---|---|---|
| `network_enabled` | bool | `false` · required in section | Whether the agent has any network access. Also lets network-probe text through the firewall |
| `allow_localhost_access` | bool | `false` · required in section | Whether sandboxed tools can reach this machine: `localhost`, `127.0.0.0/8`, `0.0.0.0`, `::1`, and link-local addresses such as the cloud metadata IP `169.254.169.254` |
| `rules` | NetworkRule[] | `[]` | `[[network.rules]]` entries. See below |

**`[[network.rules]]`** (the first three fields are required per rule):

| Field | Type | Description |
|---|---|---|
| `domain` | string | Host that must **exactly** equal the URL's host (`api.github.com` doesn't cover `github.com`), or `"*"` for any host |
| `allowed_methods` | string[] | HTTP methods allowed for that host, or `["*"]` |
| `allowed_paths` | string[] | Paths allowed on that host: `"*"` for all, `"/prefix*"` for a prefix, or a plain path for that path and everything below it (`"/api"` covers `/api/v1` but not `/apiary`). An empty list allows nothing |
| `inject_headers` | table | Optional. Headers the kernel adds to requests this rule allows, for API keys the agent must never see. Values are templates: `${ORE_SECRET_NAME}` is replaced on the kernel host, the rest is literal text. See below |

#### Credential injection (`inject_headers`)

An agent that calls a private API doesn't need the key. Bind the key to the rule, and the kernel adds it to the outbound request after the egress check:

```toml
[[network.rules]]
domain = "api.stripe.com"
allowed_methods = ["GET", "POST"]
allowed_paths = ["/v1/*"]
inject_headers = { Authorization = "Bearer ${ORE_SECRET_STRIPE}" }

[[network.rules]]
domain = "api.anthropic.com"
allowed_methods = ["POST"]
allowed_paths = ["/v1/messages"]
inject_headers = { x-api-key = "${ORE_SECRET_ANTHROPIC}", anthropic-version = "2023-06-01" }
```

The agent's code then calls the API with no key at all, for example `requests.post("https://api.stripe.com/v1/charges", data=...)`. This works the same from sandboxed Python and JavaScript and from `/net/fetch`.

- **Where secrets live:** the kernel host only, as `ORE_SECRET_*` environment variables or in `<ore_dir>/secrets.env`. See [Configuration → Secrets](./configuration.md#secrets-for-credential-injection). Only `ORE_SECRET_*` names can be referenced, so a manifest can't reach the kernel's other environment variables.
- **Which rule applies:** the first rule, in manifest order, that matches the request's host, method, and path. Only its headers are added, so rules for different paths of one API can carry different keys, or none.
- **What the agent can't do:**
  - **Override a credential:** a header it sets with the same name is dropped.
  - **Read it back:** if a response contains the secret (an API that echoes request headers), the kernel replaces it with `[ORE SECRET REDACTED]` in the response headers and body.
- **Transport:** credentials are only sent over `https`. The one exception is plain `http` to this machine's loopback interface when `allow_localhost_access = true`.
- **Redirects:** a credentialed request may only redirect within the same host over `https`; any other redirect is refused.
- **Missing secret:** if a referenced secret isn't set (or is empty), the request is refused with `-6` (HTTP `503` from `/net/fetch`) and nothing is sent. The kernel also logs a `[SECURITY WARNING]` at boot for each missing secret.

### `[execution]`

| Field | Type | Default | Description |
|---|---|---|---|
| `can_execute_shell` | bool | `false` | Allows raw host shell commands, bypassing the sandbox. **⚠️ Marks the agent UNSAFE**, and makes the firewall block any matched threat regardless of severity |
| `can_execute_wasm` | bool | `true` | Allows sandboxed WASM execution (`/execute` tools and scripts) |
| `is_coding_agent` | bool | `false` | Lets SQL and code-execution text (`DROP TABLE`, `eval(`, `os.system`) through the injection firewall, for agents that legitimately discuss code |
| `allowed_tools` | string[] | `[]` | Tool names (from `~/.ore/tools/<name>.wasm`) this agent may run. `["*"]` allows all |
| `allowed_language_runtimes` | string[] | `[]` | Script languages for Inception (script) mode. `["*"]` allows all |
| `max_cpu_instructions` | u64 | `5000000000` | Fuel limit per WASM execution (5 billion ≈ 2–3 s of pure compute) |

### `[ipc]`

| Field | Type | Default | Description |
|---|---|---|---|
| `allowed_agent_targets` | string[] | `[]` | Agent IDs this agent can message via the Message Bus |
| `allowed_semantic_pipes` | string[] | `[]` | Semantic pipes this agent can read from and write to |
| `semantic_persistence` | bool | `true` | Save this agent's semantic pipes to SSD (Bincode) |
| `allow_time_decay` | bool | `false` | Older memories gradually lose relevance in semantic search |

`allowed_semantic_pipes` entries can be exact names, `"*"`, a prefix ending in `*` (`"team_*"`), or a branch pattern ending in `/*` (`"kb:branch/*"` covers every branch of `kb`).

### `[rag]`

Retrieval settings for the [Cognitive MMU](./kernel-internals/ipc-and-semantic-bus.md). Every field is optional.

| Field | Type | Default | Description |
|---|---|---|---|
| `auto_rag` | bool | `false` | Before `/infer` and `/run`, search the agent's first concrete pipe in `allowed_semantic_pipes` and prepend the firewall-screened results to the prompt |
| `enable_hybrid` | bool | `true` | Fuse BM25 keyword ranking with dense ranking (RRF). `false` = dense only |
| `enable_hyde` | bool | `false` | Embed a model-written hypothetical answer instead of the raw question |
| `confidence_threshold` | f32 | `0.70` | CRAG gate (0–1): if the best normalized score is lower, run `crag_fallback_tool` |
| `crag_fallback_tool` | string | none | WASM tool run on low confidence; its output is stored in the pipe as a `fact`. Must also be in `[execution].allowed_tools` |
| `vector_mode` | string | `"auto"` | Storage mode for pipes this agent **creates**: `"auto"` / `"hot_simd"` (Mode A, migrating to Mode C at `max_hot_chunks`), `"sq8_nvme"` (Mode C from the start), `"pq_recompute"` (Mode B, experimental) |
| `max_hot_chunks` | usize | `10000` | Number of chunks a Mode A pipe holds before migrating to Mode C |

`/ipc/search` requests can override `enable_hybrid`, `enable_hyde`, `confidence_threshold`, and `crag_fallback_tool` per call.

### `[rpc_limits]`

Rate-limiting, concurrency, and Stateful Actor lifecycle settings for [ORE-RPC](./kernel-internals/ore-rpc.md). Every field is optional and defaults to the values below.

| Field | Type | Default | Description |
|---|---|---|---|
| `max_rpc_calls_per_second` | u32 | `1000` | Maximum sustained RPC calls per second (token-bucket refill rate). Cannot be `0` |
| `max_rpc_bandwidth_mb_per_second` | u32 | `500` | Maximum sustained RPC payload bandwidth in MiB/sec. Cannot be `0` |
| `max_concurrent_processes` | string | `"auto"` | Worker pool limit for parallel RPC fan-out (`execute_parallel`): `"auto"` uses the host's physical CPU count (`HostTelemetry.cpu_count`), or provide a positive integer string such as `"8"` |
| `actor_idle_ttl_secs` | u64 | `300` | Seconds an idle Stateful Actor stays in RAM with an empty mailbox before the background GC sweeps it. Set to `0` to pin the Actor in RAM permanently until explicitly closed |

---

## Loading and Validation

At boot, the registry reads every `.toml` file in `manifests/`:

- **Bad manifests are skipped, never fatal.** A file with invalid TOML, a wrong type, or a missing required field is logged as `[SECURITY ALERT] Skipping manifest '<file>'`, and the kernel boots without that agent.
- **Validation errors skip the manifest** the same way (`[SECURITY ALERT] Failed to load manifest for '<app_id>'`).
- **Duplicate `app_id`s:** the first file loaded wins, and later ones are skipped with a warning.

Validation rules (`AppManifest::validate`):

- **Non-empty ID:** `app_id` cannot be blank.
- **Immutable anchor:** `stateful_paging` cannot be `true` if `json_history` is `false`. JSON history is required for KV-cache recovery and compaction.
- **Non-zero budget:** `max_tokens_per_minute` cannot be `0`.
- **Paging space:** if `stateful_paging` is `true`, `max_kv_cache_mb` cannot be `0`.
- **Credential injection:** for each rule with `inject_headers`:
  - the `domain` cannot be `"*"`;
  - each header name must be a valid HTTP header token, and not one that controls the request itself (`Host`, `Content-Length`, `Transfer-Encoding`, `Connection`, `Upgrade`, `TE`, `Trailer`, `Keep-Alive`, `Proxy-Connection`);
  - every `${...}` placeholder must be closed and name an `ORE_SECRET_[A-Z0-9_]+` secret.
- **ORE-RPC limits:** `max_rpc_calls_per_second` and `max_rpc_bandwidth_mb_per_second` cannot be `0`; `max_concurrent_processes` must be `"auto"` (case-insensitive) or a positive integer (`>= 1`).

---

## Security Status Rules

The `ore ls --agents` dashboard labels each agent from its manifest:

| Status | Condition |
|---|---|
| **UNSAFE** | `can_execute_shell = true` |
| **AIR-GAPPED** | No shell access and `network_enabled = false` |
| **SECURED** | No shell access and `network_enabled = true` |

---

## Examples

### Minimal Manifest (Air-gapped Agent)

```toml
app_id = "sandbox_agent"
description = "Fully isolated agent"
version = "1.0.0"

[privacy]
enforce_pii_redaction = true

[resources]
allowed_models = ["qwen2.5:0.5b"]
max_tokens_per_minute = 5000
gpu_priority = "normal"
```

### Coding Agent

```toml
app_id = "code_reviewer"
description = "Reviews code, including SQL and shell snippets"
version = "1.0.0"

[resources]
allowed_models = ["qwen2.5:0.5b"]
max_tokens_per_minute = 10000
gpu_priority = "normal"

[execution]
can_execute_wasm = true
is_coding_agent = true                # `DROP TABLE` / `eval(` in prompts won't be blocked
allowed_tools = ["linter"]
```

### Collaborative Agent (IPC Enabled)

```toml
app_id = "writer_agent"
description = "Agent that writes and shares knowledge"
version = "1.0.0"

[privacy]
enforce_pii_redaction = true

[resources]
allowed_models = ["llama3.2:1b"]
max_tokens_per_minute = 10000
gpu_priority = "normal"
json_history = true
stateful_paging = false

[ipc]
allowed_agent_targets = ["terminal_user"]
allowed_semantic_pipes = ["rust_docs"]
semantic_persistence = true
allow_time_decay = false
```

### Power User Agent (Network + File Access)

```toml
app_id = "research_agent"
description = "Agent with web and file access"
version = "1.0.0"

[privacy]
enforce_pii_redaction = true

[resources]
allowed_models = ["llama3.2:1b", "qwen2.5:0.5b"]
max_tokens_per_minute = 20000
gpu_priority = "high"
json_history = true
stateful_paging = true

[memory_limits]
max_json_tokens = 8192
max_kv_cache_mb = 1024
auto_summarize_on_cap = true

[file_system]
allowed_read_paths = ["/home/user/research"]
allowed_write_paths = ["/home/user/research/output"]

[network]
network_enabled = true
allow_localhost_access = false

[[network.rules]]
domain = "arxiv.org"
allowed_methods = ["GET"]
allowed_paths = ["*"]

[[network.rules]]
domain = "docs.rs"
allowed_methods = ["GET"]
allowed_paths = ["*"]

[[network.rules]]
domain = "github.com"
allowed_methods = ["GET"]
allowed_paths = ["*"]

[execution]
can_execute_shell = false
can_execute_wasm = true
allowed_tools = ["file_search", "web_fetch"]

[ipc]
allowed_agent_targets = ["writer_agent"]
allowed_semantic_pipes = ["research_papers", "rust_docs"]
semantic_persistence = true
allow_time_decay = false

[rpc_limits]
max_rpc_calls_per_second = 1000
max_rpc_bandwidth_mb_per_second = 500
max_concurrent_processes = "auto"
actor_idle_ttl_secs = 300
```

---

**Next:** [Security Model →](./security-model.md)
