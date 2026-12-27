# API Reference

> All authenticated HTTP routes exposed by the Ore kernel daemon.

**Base URL:** `http://127.0.0.1:6767`

**Authentication:** Every request requires a `Authorization: Bearer <token>` header. The token is auto-generated on boot and written to `ore-kernel.token`. Unauthorized requests receive `401 UNAUTHORIZED`.

**Response formats:** `/health`, `/ps`, `/ls`, `/top`, `/agents`, and `/manifests` return **JSON** when the request sends `Accept: application/json`, and a human-readable text table otherwise. The CLI uses the JSON form. Other routes return plain text unless noted.

---

## System Routes

Source: [`ore-server/src/handlers/system.rs`](../ore-server/src/handlers/system.rs)

### `GET /health`

Kernel health check.

```bash
curl -H "Authorization: Bearer $(cat ore-kernel.token)" \
     -H "Accept: application/json" \
     http://127.0.0.1:6767/health
```

**JSON response** (`KernelHealthResponse`):
```json
{
  "status": "ONLINE",
  "version": "0.1.0",
  "engine": "Native Candle Engine",
  "device": "Host CPU (SIMD)",
  "ore_dir": "/home/user/.ore",
  "loaded_models": 1,
  "registered_agents": 8,
  "uptime_seconds": 5321
}
```

Without the `Accept` header, the same information comes back as text starting with `Ore Kernel is ALIVE & HEALTHY (v0.1.0)`.

---

### `GET /ps`

List models currently loaded in memory.

**JSON response** (`PsResponse`):
```json
{
  "models": [
    {
      "model_name": "qwen2.5:0.5b",
      "engine": "Native Candle Engine",
      "device": "Host CPU (SIMD)",
      "status": "IDLE",
      "active_requests": 0,
      "host_ram_mb": 500,
      "gpu_vram_mb": 0,
      "last_used_secs": 12,
      "current_app_id": "openclaw"
    }
  ],
  "total_ram_mb": 500,
  "total_vram_mb": 0
}
```

---

### `GET /ls`

List all models installed on disk.

**JSON response** (`LsResponse`):
```json
{
  "models": [
    {
      "name": "qwen2.5:0.5b",
      "format": "GGUF (Quantized)",
      "size_bytes": 491400032,
      "modified_at": "2026-03-24 14:30:00",
      "is_loaded": true
    }
  ]
}
```

---

### `GET /top`

System telemetry and subsystem status (what `ore top` displays).

**JSON response** (`TopTelemetryResponse`): host telemetry (`host`), the accelerator and its VRAM figures (`accelerator_device`, `vram_total_mb`, `vram_used_mb`, `vram_free_mb`, `vram_reserved_mb`, `vram_safety_margin_mb`), and a status line per subsystem (`engine_name`, `scheduler_summary`, `active_models_count`, `registered_agents_count`, `context_firewall`, `semantic_bus_cache_count`, `wasm_sandbox`). See `ore-common/src/protocol.rs` for the exact schema.

---

### `GET /kill/:app_id`

Emergency stop for an agent's inference state: drops the agent's in-memory KV cache from the engine. Frozen memory on disk is kept (use `/clear` to wipe it).

```bash
curl -H "Authorization: Bearer $(cat ore-kernel.token)" \
     http://127.0.0.1:6767/kill/cyber_spider
```

**Response:**
```text
SUCCESS: App 'cyber_spider' context wiped from GPU Memory.
```

---

### `GET /agents`

Agent security dashboard: every registered agent with its permissions and a status label.

**JSON response** (`AgentsResponse`):
```json
{
  "agents": [
    {
      "app_id": "cyber_spider",
      "version": "1.0.0",
      "allowed_models": ["qwen2.5:0.5b"],
      "priority": "normal",
      "network_enabled": true,
      "filesystem_permissions": "Read-Only",
      "execution_engine": "Shell (Risk)",
      "pii_enforcement": false,
      "status": "UNSAFE"
    }
  ]
}
```

`status` is `UNSAFE` (shell access), `AIR-GAPPED` (no network), or `SECURED`. `filesystem_permissions` is `Read/Write`, `Read-Only`, `Write-Only`, or `Isolated`; `execution_engine` is `Shell (Risk)`, `WASM Sandbox`, or `Prompt-Only`.

---

### `GET /manifests`

Raw permission matrix for every manifest file.

**JSON response** (`ManifestsResponse`): a `manifests` array of `{ file_name, app_id, network, file_io, execution, pii_scrubbing }` strings.

---

### `GET /pull/:model`

Install a model through the active driver.

```bash
curl -H "Authorization: Bearer $(cat ore-kernel.token)" \
     http://127.0.0.1:6767/pull/qwen2.5:0.5b
```

**Response:**
```text
SUCCESS: Model 'qwen2.5:0.5b' installed.
```

With the **Ollama** engine this runs `ollama pull`. With the **native** engine it does nothing and reports success: use `ore pull <model>`, which downloads from Hugging Face directly.

---

### `GET /load/:model`

Pre-load a model so the first request doesn't pay the load time.

**Response:** `SUCCESS: Model 'qwen2.5:0.5b' loaded.` or `KERNEL ERROR: …`

---

### `GET /expel/:model`

Force-evict a model from memory.

**Response:** `SUCCESS: Model 'qwen2.5:0.5b' has been forcefully evicted from GPU VRAM.` or `KERNEL ERROR: …`

---

### `GET /clear/:app_id`

Wipe an agent's frozen memory (chat history and saved KV cache) from SSD and RAM.

**Response:** `SUCCESS: Memory for Agent 'my_agent' has been wiped clean from SSD and RAM.`

---

### `GET /compact/:app_id`

Force a memory compaction cycle for an agent: the model summarizes the chat history into a dense fact list, and the stale physical KV cache is discarded. Requires `json_history = true` in the agent's manifest.

**Response:** `SUCCESS: Memory for Agent 'my_agent' manually compacted.`, or `KERNEL ERROR: …` (unregistered agent, no JSON history) / `ORE KERNEL ALERT: GPU unavailable - …`

---

### `POST /execute`

Executes a pre-compiled `.wasm` tool (**Tool Mode**), runs an autonomous script (**Script Mode** / Inception), OR executes a raw host shell command (**Shell Mode**).

Source: [`ore-server/src/execution/mod.rs`](../ore-server/src/execution/mod.rs)

#### 1. Tool Mode ("Console Cartridges")
Invokes a pre-compiled WASM binary, `~/.ore/tools/<tool_name>.wasm`. Requires `can_execute_wasm = true` and the tool listed in `allowed_tools`.

```bash
curl -X POST \
     -H "Authorization: Bearer $(cat ore-kernel.token)" \
     -H "Content-Type: application/json" \
     -d '{
       "app_id": "openclaw",
       "tool_name": "file_search",
       "args": ["--path", "/workspace"],
       "input_data": "optional STDIN data"
     }' \
     http://127.0.0.1:6767/execute
```

#### 2. Script Mode ("Inception")
Materializes and runs dynamic Python, JavaScript, or TypeScript scripts inside the WASM sandbox using pre-compiled runtimes (`system-py.wasm`, `system-js.wasm`). Requires language in `allowed_language_runtimes`.

- **Pure TypeScript Fast-Path:** TypeScript (`"ts"` or `"typescript"`) with no external npm packages is transpiled on the fly via `esbuild` in a staging directory (`_transpile_ts`) with zero installation latency.
- **Smart NPM Package Caching:** Package dependencies (`dependencies: ["lodash", "zod"]`) are sorted, SHA-256 hashed, and cached in `cache/npm/<hash>/`. Cache hits completely bypass `npm install` and bundle directly.
- **Top-Level Await Safeguard:** Script bodies are wrapped in an async error boundary that safely captures top-level `await` and routes unhandled promise rejections to STDERR.
- **Network Access:** Sandboxed scripts make HTTP requests with their usual libraries (`requests`, `httpx`, `urllib` in Python; `fetch`, `http`, `axios` in JS/TS). The runtime shims send each one through the native host bridge (`_ore` / `__ore__`) to the kernel's `ore::fetch` host syscalls, which apply the agent's `[[network.rules]]` and any `inject_headers` credentials. Scripts can also call the bridge directly: `import _ore; _ore.fetch(...)` in Python, `globalThis.__ore__.fetch(...)` in JS/TS. See [`guests/README.md`](../guests/README.md).

```bash
curl -X POST \
     -H "Authorization: Bearer $(cat ore-kernel.token)" \
     -H "Content-Type: application/json" \
     -d '{
       "app_id": "wasm_agent",
       "language": "python",
       "script": "import requests\nr = requests.get(\"https://httpbin.org/get\")\nprint(r.status_code)",
       "dependencies": ["requests"],
       "input_data": "optional STDIN data"
     }' \
     http://127.0.0.1:6767/execute
```

#### 3. Shell Mode (Raw Host Shell Bypass)
Executes a raw host command directly. Requires `can_execute_shell = true` in the agent's manifest. **⚠️ Flags the agent as UNSAFE.**

```bash
curl -X POST \
     -H "Authorization: Bearer $(cat ore-kernel.token)" \
     -H "Content-Type: application/json" \
     -d '{
       "app_id": "terminal_user",
       "shell_command": "git status --short"
     }' \
     http://127.0.0.1:6767/execute
```

#### Schema Reference

| Field | Type | Required | Description |
|---|---|---|---|
| `app_id` | string | ✅ | Registered App ID defining manifest permissions |
| `tool_name` | string | ❌ (Tool Mode) | Name of pre-compiled tool binary in `tools/` (without `.wasm`) |
| `args` | string[] | ❌ (Tool Mode) | CLI arguments passed to the WASM cartridge |
| `input_data` | string | ❌ (Tool/Script) | Complex text or JSON passed into the sandbox via STDIN |
| `language` | string | ❌ (Script Mode) | Language runtime: `"python"`, `"py"`, `"js"`, `"javascript"`, `"ts"`, `"typescript"` |
| `script` | string | ❌ (Script Mode) | Script code content to dynamically materialize and execute |
| `dependencies` | string[] | ❌ (Script Mode) | List of package dependencies (e.g., `["requests", "numpy"]`) |
| `shell_command` | string | ❌ (Shell Mode) | Host shell command to execute directly on the host OS |

> **Mode Selection Rule:** Exactly one mode must be provided per request (`tool_name`, `script`, or `shell_command`). Ambiguous or empty requests return a descriptive error.

**Response:** plain text. The tool's stdout, then `--- STDERR ---` and its stderr if any (each capped at 10 MiB). If the run failed, the output ends with exactly one `KERNEL ERROR:` line:

| Outcome | Last line of the response |
|---|---|
| Success (returned, or exited with status 0) | *(nothing extra)* |
| Exited with a non-zero status (Go panic, uncaught Python exception, `exit(1)`) | `KERNEL ERROR: Guest exited with status N` |
| Fuel limit reached | `KERNEL ERROR: Sandbox Trap: CPU Fuel Exhausted (Runaway AI or Infinite Loop Detected)` |
| Any other trap (panic, abort, out-of-bounds access, stale plugin pointer) | `KERNEL ERROR: <trap message>` |

Requests rejected before the tool runs (unregistered agent, tool not in `allowed_tools`, missing `.wasm`, ambiguous mode) return a single error line instead, such as `KERNEL ERROR: Tool 'x' is not whitelisted in manifest. Add it to allowed_tools.` To detect any failure, check whether the response contains `KERNEL ERROR`.

---


## Inference Routes

Source: [`ore-server/src/handlers/inference.rs`](../ore-server/src/handlers/inference.rs)

### `POST /infer`

A stateful agent turn: the agent's own manifest, conversation history, and KV cache. This is the route for autonomous agents. The agent is named by the `X-App-ID` header (`X-Agent-ID` also works); the model is the first concrete entry in its `allowed_models`.

```bash
curl -X POST http://127.0.0.1:6767/infer \
     -H "Authorization: Bearer $(cat ore-kernel.token)" \
     -H "X-App-ID: forensics_agent" \
     -H "Content-Type: application/json" \
     -d '{"prompt": "Here is the crash dump: ..."}'
```

**Request Body:**
```json
{ "prompt": "Text of any length, used verbatim (my_variable_name stays intact)" }
```

**Response:** the model's full answer as plain text (not streamed; use `POST /run` for streaming).

**Pipeline:** Auth → Identity header → Manifest → Rate limit → Firewall (injection + PII) → Auto-RAG (HyDE, hybrid search, CRAG, screened context) → Scheduler → Inference → Page-out history & KV cache → Compaction if a limit was hit

**Errors:** `400` missing identity header · `401` unregistered agent · `429` rate limit (1,000 tokens charged per request) · `403` firewall block (`ORE KERNEL ALERT: SECURITY BREACH …`) · `503` GPU unavailable. The body is limited to 2 MB (Axum's default), far beyond any model's context window.

### `GET /infer/:prompt` (legacy)

The same agent turn with the prompt in the URL, kept for quick `curl` debugging. Underscores are turned into spaces as a typing shortcut, so it isn't safe for code, and long prompts hit URL length limits. Agents should use `POST /infer`.

```bash
curl -H "Authorization: Bearer $(cat ore-kernel.token)" -H "X-App-ID: openclaw" \
     http://127.0.0.1:6767/infer/What_is_a_mutex
```

---

### `POST /run`

Streamed inference with rate limiting, firewall, and scheduler admission.

```bash
curl -X POST \
     -H "Authorization: Bearer $(cat ore-kernel.token)" \
     -H "Content-Type: application/json" \
     -d '{"app_id": "my_agent", "model": "qwen2.5:0.5b", "prompt": "Explain ownership in Rust"}' \
     http://127.0.0.1:6767/run
```

**Request Body:**
```json
{
  "app_id": "my_agent",
  "model": "qwen2.5:0.5b",
  "prompt": "Explain ownership in Rust"
}
```

**Response:** a chunked plain-text stream of tokens, written as they're generated.

**Errors:** `401` for an unregistered `app_id`; `403` with `ORE KERNEL ALERT: Model '…' is not in allowed_models for agent '…'.` when the model isn't in the agent's `allowed_models` (`"*"` allows all); `429` when the agent's rate limit is exceeded (each request is charged 1,000 tokens); `403` with `ORE KERNEL ALERT: SECURITY BREACH …` when the firewall blocks the prompt; and `503` when the scheduler can't admit the request.

The `ore run` CLI command calls this route as `terminal_user`, whose manifest ships with `allowed_models = ["*"]`.

---

## IPC Routes

Source: [`ore-server/src/handlers/ipc.rs`](../ore-server/src/handlers/ipc.rs)

### `POST /ipc/share`

Write knowledge to a Semantic Bus pipe. The text is chunked, each chunk is embedded, and the chunks are stored in the pipe (and persisted to SSD if the agent has `semantic_persistence = true`).

```bash
curl -X POST \
     -H "Authorization: Bearer $(cat ore-kernel.token)" \
     -H "Content-Type: application/json" \
     -d '{
       "source_app": "writer_agent",
       "target_pipe": "rust_docs",
       "knowledge_text": "Rust ownership means each value has exactly one owner. ...",
       "chunk_size": 100,
       "chunk_strategy": "sentence_window",
       "category": "fact"
     }' \
     http://127.0.0.1:6767/ipc/share
```

| Field | Type | Required | Description |
|---|---|---|---|
| `source_app` | string | ✅ | The app writing the knowledge (pipe must match `allowed_semantic_pipes`) |
| `target_pipe` | string | ✅ | Pipe (or branch) to write to |
| `knowledge_text` | string | ✅ | Raw text to chunk and embed |
| `chunk_size` | usize | ❌ | Words per chunk, or the context window for `sentence_window` (default: 100) |
| `chunk_overlap` | usize | ❌ | Overlap between chunks (default: 20). If it's ≥ `chunk_size`, `chunk_size / 4` is used instead |
| `chunk_strategy` | string | ❌ | `"sliding_window"` (default), `"sentence_aware"`, `"sentence_window"`, `"paragraph"`, `"exact_match"` |
| `category` | string | ❌ | Memory tier: `"fact"`, `"skill"`, `"directive"`, or `"general"` (default) |

With `sentence_window`, each sentence is embedded on its own while the stored `context_payload` keeps its surrounding ~`chunk_size` words. See [IPC & Semantic Bus](./kernel-internals/ipc-and-semantic-bus.md#chunking-strategies-chunk_text).

**Response:** plain text, `SUCCESS: …` or a `KERNEL ALERT` / `KERNEL ERROR` line (unregistered agent, pipe not permitted, embedding failure).

---

### `POST /ipc/search`

Hybrid search over a pipe: dense vector similarity and BM25 keyword matching, fused with Reciprocal Rank Fusion. Optionally runs HyDE first and a CRAG fallback tool when confidence is low.

```bash
curl -X POST \
     -H "Authorization: Bearer $(cat ore-kernel.token)" \
     -H "Content-Type: application/json" \
     -d '{
       "source_app": "writer_agent",
       "target_pipe": "rust_docs",
       "query": "How does ownership work?",
       "top_k": 3,
       "filter_category": "fact"
     }' \
     http://127.0.0.1:6767/ipc/search
```

| Field | Type | Required | Description |
|---|---|---|---|
| `source_app` | string | ✅ | The app performing the search (pipe must match `allowed_semantic_pipes`) |
| `target_pipe` | string | ✅ | Pipe (or branch) to search |
| `query` | string | ✅ | Natural-language query |
| `top_k` | usize | ❌ | Number of results (default: 5) |
| `filter_app` | string | ❌ | Only return chunks written by this app |
| `filter_category` | string | ❌ | Only return chunks of this tier: `"fact"`, `"skill"`, `"directive"`, `"general"` |
| `enable_hybrid` | bool | ❌ | Override the manifest's `[rag].enable_hybrid` (BM25 + dense fusion) |
| `enable_hyde` | bool | ❌ | Override `[rag].enable_hyde` |
| `confidence_threshold` | f32 | ❌ | Override `[rag].confidence_threshold` (0–1) for the CRAG gate |
| `crag_fallback_tool` | string | ❌ | Override `[rag].crag_fallback_tool`. The tool must still be in the agent's `allowed_tools` |

**Response:** a JSON array of results, best first. Scores are normalized to [0, 1].

```json
[
  {
    "text": "Rust ownership means each value has exactly one owner.",
    "context_payload": "… the surrounding sentences returned for prompting …",
    "score": 0.98,
    "source_app": "scraper_agent",
    "timestamp": 1711728200,
    "category": "fact",
    "is_crag_fallback": false
  }
]
```

`text` is the matched probe; `context_payload` is the passage to give the model. `is_crag_fallback` marks chunks that a CRAG fallback tool just fetched.

**Errors:** `401` unregistered agent · `403` pipe not permitted.

---

### `POST /ipc/pipe/branch`

Create a copy-on-write branch of a pipe. Writes to the branch go to its own delta; the base is untouched until a merge.

```bash
curl -X POST \
     -H "Authorization: Bearer $(cat ore-kernel.token)" \
     -H "Content-Type: application/json" \
     -d '{"app_id": "agent_alpha", "base_pipe": "kb", "branch_pipe": "kb:branch/task_42"}' \
     http://127.0.0.1:6767/ipc/pipe/branch
```

The agent must be allowed on both pipes (a pattern like `"kb:branch/*"` covers all branches of `kb`).

**Response:** `200` `SUCCESS: Forked branch '…' from base '…' (Zero-copy CoW).` · `400` the branch already exists or the base can't be loaded · `401` / `403` as above.

---

### `POST /ipc/pipe/diff`

List the branch's staged chunks that haven't been merged.

```json
{ "app_id": "auditor", "base_pipe": "kb", "branch_pipe": "kb:branch/task_42" }
```

**Response:**
```json
{
  "base_pipe": "kb",
  "branch_pipe": "kb:branch/task_42",
  "delta_count": 1,
  "staged_chunks": [
    { "id": 812, "text": "…", "context_payload": "…", "source_app": "agent_alpha", "timestamp": 1711728200, "category": "fact" }
  ]
}
```

Requires access to the branch pipe. `400` if the pipe isn't a branch of that base.

---

### `POST /ipc/pipe/merge`

Append a branch's staged chunks to its base pipe and persist the base.

```json
{ "app_id": "auditor", "base_pipe": "kb", "branch_pipe": "kb:branch/task_42", "delete_branch_after_merge": true }
```

| Field | Type | Required | Description |
|---|---|---|---|
| `app_id` | string | ✅ | Must be allowed on both the base and the branch pipe |
| `base_pipe` | string | ✅ | The branch's base |
| `branch_pipe` | string | ✅ | The branch to merge |
| `delete_branch_after_merge` | bool | ❌ | Remove the branch afterwards (default: `false`; a kept branch has its deltas emptied) |

All checks run before anything changes; if the merge fails part-way, the staged chunks are returned to the branch.

**Response:** `200` `SUCCESS: Merged N chunks from '…' into '…' (Crash-consistent SSD commit).` · `400` wrong base or base not mergeable · `401` / `403` as above.

---

### `POST /ipc/pipe/raptor_build`

Build a RAPTOR summary tree over a pipe: cluster related chunks, summarize each cluster with the agent's model, and store the summaries (recursively, level by level) back in the pipe.

```json
{ "app_id": "researcher", "target_pipe": "kb", "cluster_size": 4, "max_levels": 2 }
```

| Field | Type | Required | Description |
|---|---|---|---|
| `app_id` | string | ✅ | Agent whose model and GPU quota are used; must be allowed on `target_pipe` |
| `target_pipe` | string | ✅ | Pipe to summarize |
| `cluster_size` | usize | ❌ | Chunks per cluster (default: 4, clamped to 2–10) |
| `max_levels` | usize | ❌ | Maximum tree depth (default: 2) |

**Response:** `{ "target_pipe": "kb", "generated_summaries": 12, "tree_levels": 2 }` once the tree is built. Each summary costs one LLM call, so large pipes take a while. Re-running adds a new set of summaries.

---

### `POST /ipc/send`

Send a direct message from one agent to another via the Message Bus.

```bash
curl -X POST \
     -H "Authorization: Bearer $(cat ore-kernel.token)" \
     -H "Content-Type: application/json" \
     -d '{
       "from_app": "openclaw",
       "to_app": "writer_agent",
       "payload": "Please summarize the latest Rust RFC"
     }' \
     http://127.0.0.1:6767/ipc/send
```

The sender must have the target listed in `allowed_agent_targets` in its manifest.

**Response:** `SUCCESS: Message delivered.`, or a `KERNEL ALERT` / `KERNEL ERROR` line. Each agent's inbox holds up to **1,024** pending messages; when it's full, new messages are rejected with `Target agent '…' queue is full (capacity: 1024). Backpressure applied.`

---

### `GET /ipc/listen/:app_id`

Poll for the next incoming message. No registration is needed: an agent's inbox is created the first time a message is sent to it. The `app_id` must be registered.

```bash
curl -H "Authorization: Bearer $(cat ore-kernel.token)" \
     http://127.0.0.1:6767/ipc/listen/writer_agent
```

**Response:** JSON, either the next pending message or `null` if the inbox is empty (or the `app_id` is unknown):

```json
{
  "from_app": "openclaw",
  "to_app": "writer_agent",
  "payload": "Please summarize the latest Rust RFC",
  "timestamp": 1711728200
}
```

---

## RPC Routes

Source: [`ore-server/src/handlers/rpc.rs`](../ore-server/src/handlers/rpc.rs)

Binary cross-sandbox RPC and Stateful Actor lifecycle endpoints (see [ORE-RPC & Stateful Actors](./kernel-internals/ore-rpc.md)). Unlike `/execute`, `/rpc` accepts and returns raw `application/octet-stream` payloads and uses HTTP headers for routing and rate limiting against `[rpc_limits]`.

### `POST /rpc`

Invokes a function or route on a Stateless Tool (`X-Tool-Name`) or a live Stateful Actor (`X-Resource-URI`).

```bash
# Stateless tool call
curl -X POST \
     -H "Authorization: Bearer $(cat ore-kernel.token)" \
     -H "Content-Type: application/octet-stream" \
     -H "X-App-ID: my_agent" \
     -H "X-Tool-Name: math_tool" \
     -H "X-Func-Name: add" \
     --data-binary '{"a": 2, "b": 3}' \
     http://127.0.0.1:6767/rpc

# Stateful Actor call (using CapabilityUri returned by /rpc/spawn)
curl -X POST \
     -H "Authorization: Bearer $(cat ore-kernel.token)" \
     -H "Content-Type: application/octet-stream" \
     -H "X-App-ID: my_agent" \
     -H "X-Resource-URI: ore://local/res/7f8a9b2c-..." \
     -H "X-Func-Name: increment" \
     --data-binary '1' \
     http://127.0.0.1:6767/rpc
```

**Headers:**

| Header | Required | Description |
|---|---|---|
| `X-App-ID` | ✅ | Registered App ID whose `[execution]` and `[rpc_limits]` permissions apply |
| `X-Func-Name` | ✅ | Exported function name (or route key for `ore_rpc_handler`) |
| `X-Resource-URI` | ❌* | Target Stateful Actor URI (`ore://<node>/res/<uuid>`). *Either `X-Resource-URI` or `X-Tool-Name` is required* (`X-Resource-URI` takes precedence) |
| `X-Tool-Name` | ❌* | Target `.wasm` tool name in `tools/` (with or without `.wasm`), or remote `http(s)://` endpoint |

**Response:** `200 OK` with `Content-Type: application/octet-stream` containing raw binary output bytes.

**Errors:** `400` missing `X-App-ID`, `X-Func-Name`, or target header · `401` unregistered agent · `403` `can_execute_wasm = false` or tool not in `allowed_tools` · `404` tool or actor URI not found / expired · `429` `[rpc_limits]` call-rate or bandwidth quota exceeded · `500` execution error.

---

### `POST /rpc/spawn`

Boots a persistent Stateful Actor (`LiveRpcInstance`) in RAM with a bounded 1,024-message mailbox and returns its `CapabilityUri` (`ore://local/res/<uuid>`).

```bash
curl -X POST \
     -H "Authorization: Bearer $(cat ore-kernel.token)" \
     -H "X-App-ID: my_agent" \
     -H "X-Tool-Name: counter_actor" \
     http://127.0.0.1:6767/rpc/spawn
```

**Headers:** `X-App-ID` (required), `X-Tool-Name` (required).

**Response:** `200 OK` plain text containing the spawned URI, e.g. `ore://local/res/7f8a9b2c-...`. The actor stays alive in RAM across calls until closed via `DELETE /rpc/res/:id` or reclaimed after `[rpc_limits].actor_idle_ttl_secs` (`0` pins it permanently).

**Errors:** `400` missing header · `401` unregistered agent · `403` `can_execute_wasm = false` or tool not in `allowed_tools` · `404` tool `.wasm` not found · `429` `[rpc_limits]` rate limit exceeded · `500` actor boot error.

---

### `DELETE /rpc/res/:id`

Fast-path RAII drop to close a Stateful Actor's mailbox immediately and reclaim its Wasmtime `Store` from RAM.

```bash
curl -X DELETE \
     -H "Authorization: Bearer $(cat ore-kernel.token)" \
     http://127.0.0.1:6767/rpc/res/7f8a9b2c-...
```

**Response:** `200 OK` `SUCCESS: Stateful Actor '<id>' closed and RAM reclaimed.`, or `404` if not found or already closed.

---

### `GET /rpc/ws/:tool_name` (WebSocket Stream Handler)

Full-duplex WebSocket streaming handler (`websocket_stream_handler` in `ore-server/src/handlers/rpc.rs`) that boots `<tool_name>.wasm` via `boot_rpc_instance`, invokes its exported `ore_stream_handler(stream_id: u32)`, and bridges WebSocket Binary/Text messages to `StreamManager` (`STREAM_BUFFER_CAPACITY = 16`, backpressured).

> [!NOTE]
> `websocket_stream_handler` is implemented in `ore-server/src/handlers/rpc.rs` (with Axum's `ws` feature and `futures-util`), and still needs `.route("/rpc/ws/:tool_name", get(handlers::rpc::websocket_stream_handler))` mounted in `ore-server/src/main.rs` before HTTP clients can connect.

**Headers:** `X-App-ID` (required). Enforces `can_execute_wasm`, `allowed_tools`, and `[rpc_limits]` rate limiting (`400`, `401`, `403`, `429`) before upgrading to WebSocket.

> **Python Client:** [`examples/ore_client.py`](../examples/ore_client.py) exposes `ore.rpc(app_id, tool_or_uri, func_name, payload)`, `ore.rpc_spawn(app_id, tool_name)`, and `ore.rpc_close(uri_or_id)`.

---

**Next:** [Manifest Reference →](./manifest-reference.md)
