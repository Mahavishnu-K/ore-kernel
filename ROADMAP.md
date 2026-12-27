# Ore Roadmap

Ore is **alpha** (v0.1.0). This page tracks what's built, what's next, and where help is most useful. Items are checked only when they're implemented in the code on `main`/`dev`. See the [CHANGELOG](CHANGELOG.md) for release-by-release detail.

**Legend:** ✅ done · 🚧 in progress or partial · ⬜ not started

| Phase | Status |
|---|---|
| [1. Foundation](#phase-1-foundation) | ✅ Done |
| [2. VRAM manager](#phase-2-vram-manager) | 🚧 Mostly done |
| [3. Sandboxed execution](#phase-3-sandboxed-execution) | ✅ Done |
| [3b. Cognitive MMU](#phase-3b-cognitive-mmu) | 🚧 Core done |
| [4. Hardening](#phase-4-hardening-current-focus) | 🚧 **Current focus** |
| [5. Agent coordination and SDKs](#phase-5-agent-coordination-and-sdks) | ⬜ Planned |
| [6. Beyond one machine](#phase-6-beyond-one-machine) | ⬜ Exploratory |

---

## Phase 1: Foundation

✅ The kernel daemon, permission model, and inference backends.

- [x] **Driver abstraction (HAL):** the `InferenceDriver` trait, with Ollama (HTTP) and native Candle backends.
- [x] **Native inference:** pure-Rust GGUF inference for Llama, Qwen2, Qwen3, and Qwen3-MoE on CPU, CUDA, and Metal, with fused MoE kernels.
- [x] **App registry and manifests:** per-agent TOML manifests covering models, file system, network, execution, and IPC, validated at boot.
- [x] **Auth and rate limiting:** bearer-token middleware on every route, plus per-agent `max_tokens_per_minute`.
- [x] **Context firewall:** regex-based PII redaction and prompt-injection heuristics.
- [x] **Message Bus (IPC tier 1):** agent-to-agent messaging gated by `allowed_agent_targets`.
- [x] **Semantic Bus (IPC tier 2):** shared vector memory with on-demand embedders (BERT / all-MiniLM, Nomic v1.5), an embedding cache, chunking strategies, time decay, persistence, and TTL garbage collection.
- [x] **CLI and package manager:** `ore init`, `ore pull` (streams GGUF and safetensors from Hugging Face), `ore run`, `ore manifest`, and `ore top`.

## Phase 2: VRAM manager

🚧 Turning Ore from an API proxy into a memory manager for the GPU.

- [x] **KV-cache paging:** physical KV caches are serialized to `.safetensors` on disk and restored on the agent's next turn, with background compaction and JSON-history fallback.
- [x] **VRAM bin-packing:** `ModelRegistry` + `MemoryAccountant` + NVML readings let multiple models share VRAM, with admission control from GGUF geometry and LRU eviction.
- [ ] **Priority scheduling:** `gpu_priority` is parsed from manifests but not yet used by the scheduler. Agents should be admitted by priority, not just arrival order.
- [ ] **Non-NVIDIA VRAM readings:** on AMD and Intel discrete GPUs the scheduler currently falls back to *system* RAM figures. This needs real VRAM providers (e.g. ROCm SMI, Level Zero).
- [ ] **LoRA multiplexing:** hold one base model in VRAM and hot-swap small LoRA adapters per agent, as declared in the manifest.
- [ ] **More native architectures:** Mistral, Gemma, Phi, DeepSeek, and GLM loaders for the Candle engine.

## Phase 3: Sandboxed execution

✅ Giving agents tools without giving them the host.

- [x] **WASM sandbox:** `wasmtime` execution with CPU fuel limits, run on a dedicated blocking thread.
- [x] **Capability-based file system:** only manifest-listed directories are mounted; read-only paths have no write permission at the WASI boundary.
- [x] **Layer 7 egress proxy:** no raw sockets; outbound HTTP is checked against domain, method, and path rules.
- [x] **AOT caching:** compiled modules are cached as `.cwasm` and memory-mapped on later runs (~10 ms start-up), and invalidated by file timestamps.
- [x] **Polyglot toolchain:** `ore mktool` builds tools from Rust, Go, Python, JS, TS, Zig, C, and C++, including whole project directories.
- [x] **Script mode (Inception):** agents can run generated Python, JS, and TS scripts in the sandbox, with runtime shims for `requests`, `httpx`, and CommonJS, fast-path TypeScript transpilation, Top-Level Await promise wrapping, and SHA-256 dependency caching.
- [x] **WASM Guest Runtimes (`guests/`):** reproducible build pipelines for `system-py.wasm` (CPython 3.12 + wasi-vfs) and `system-js.wasm` (QuickJS-NG + Node polyfills), with embedded native C bridges (`_ore`, `__ore__`).
- [x] **Host Syscalls (`ore::fetch`, `ore::fetch_async`):** direct synchronous and non-blocking asynchronous egress HTTP syscalls with custom JSON request headers and response streaming.
- [x] **`ore-ld` dynamic linker:** `ore_dlopen` / `ore_dlsym` load `.wasi.so` plugins into a host's linear memory for zero-copy calls, with SDKs for Rust (`ore-sys`), C/C++ (`ore.h`), and Zig (`ore.zig`).
- [x] **`ore-rpc` & Stateful Actors:** shared-nothing cross-sandbox `memcpy`, multi-route `ore_rpc_handler`, persistent `ore://` Actors with 1,024-capacity mailboxes and Idle-TTL GC, full-duplex backpressured streaming (`StreamManager`, `ore_stream_*`, `Stream`, `ore_stream_export!`), `[rpc_limits]` token-bucket rate limiting across HTTP and all four `ore_rpc_*` host syscalls, HTTP gateway (`/rpc`, `/rpc/spawn`, `/rpc/res/:id`), and SDKs (`ore-sys::rpc`, `ore.h`, `ore.zig`).
- [X] **Streaming & WebSocket route wiring:** mount `websocket_stream_handler` (`/rpc/ws/:tool_name`) in `ore-server/src/main.rs`, register `register_ore_stream` inside `WasmSandbox::execute()` (currently wired only in `boot_rpc_instance`), and enforce `is_tool_allowed` + path-traversal checks inside `ore_stream_open` via `RpcManager`.
- [x] **Host shell mode:** an explicit escape hatch (`can_execute_shell = true`) that flags the agent as UNSAFE.

## Phase 3b: Cognitive MMU

🚧 Kernel-native agent memory, with no external database. See [IPC & Cognitive MMU](docs/kernel-internals/ipc-and-semantic-bus.md).

- [x] **Hybrid retrieval:** BM25 sparse index + dense search, fused with normalized Reciprocal Rank Fusion; identifiers and error codes match exactly.
- [x] **Memory tiers:** `fact` / `skill` / `directive` / `general` tags on every chunk, filterable at search time.
- [x] **Sentence-window chunks:** a tight per-sentence probe for embedding, with a wider context passage returned to the model.
- [x] **Copy-on-write branches:** branch, diff, and merge for shared pipes, with validation before any state changes and rollback on failure.
- [x] **Autonomous RAG:** `[rag].auto_rag` grounding for `/infer` and `/run`, HyDE, and a CRAG fallback that runs a sandboxed tool on low confidence; retrieved chunks pass the firewall.
- [x] **Storage modes:** Mode A (RAM) with automatic migration to Mode C (`int8` in RAM + memory-mapped `f32` on disk) at `max_hot_chunks`.
- [x] **RAPTOR summary trees:** recursive cluster summaries with centroid embeddings, built under a GPU lease.
- [x] **Durable persistence:** load-before-write, `fsync` + atomic rename, settings stored with the data, corrupt files quarantined, restart tests for both modes.
- [x] **Measured performance:** `criterion` benchmarks for `search_pipe` across pipe sizes and modes, published in `docs/benchmarks.md` and the README.
- [ ] **Mode B in production:** train the PQ codebook on real data (`train_mini_batch` exists but isn't run outside tests) and persist Mode B pipes.
- [ ] **Branch persistence:** branches are RAM-only and don't survive a restart.
- [ ] **Distinct `hot_simd` mode:** currently identical to `auto`; it should keep a pipe in RAM and evict instead of migrating.
- [ ] **Adaptive query routing, RAG-Fusion, contextual enrichment:** from the original Cognitive MMU design, not yet built.

## Phase 4: Hardening (current focus)

🚧 Making the existing features trustworthy before adding more. This is where contributions help most.

- [ ] **Adversarial sandbox tests:** path traversal and symlink escapes from mounted directories, fuel exhaustion, egress-rule bypasses (redirects, IP literals, IDN hostnames, `localhost` aliases), and malformed `.wasm` / `.wasi.so` input.
- [ ] **Firewall tests and tuning:** measure false positives (for example, SQL questions tripping the SQL-injection rule, or long numbers matched as card numbers) and false negatives on paraphrased injections. Document clearly what the firewall can and can't catch.
- [ ] **Panic safety:** replace `unwrap()` on locks and I/O in kernel paths with proper errors, so one bad request can't poison a mutex or take down the daemon.
- [ ] **Reproducible benchmarks:** a `bench/` harness with fixed models, context lengths, and hardware notes for KV paging, sandbox start-up, and scheduler throughput.
- [ ] **Stable formats:** version the KV-cache and Semantic Bus on-disk formats so upgrades migrate saved state. (Today, unreadable pipe files are quarantined as `.corrupt-<timestamp>` rather than lost.)

## Phase 5: Agent coordination and SDKs

⬜ Making Ore easy to adopt and letting the kernel drive agents.

- [ ] **Python and TypeScript SDKs:** publish `ore-sdk` (PyPI) and `@ore/sdk` (npm) wrapping inference, the Message Bus, the Semantic Bus, sandbox execution, and `ore-rpc` (`examples/ore_client.py` already wraps `/rpc`, `/rpc/spawn`, and `/rpc/res/:id`).
- [ ] **Event-driven wake-ups:** a manifest field such as `wake_up_on_pipe_update = "pipe_name"`, so the kernel notifies an agent when a pipe it watches changes, instead of agents polling.
- [ ] **Streaming IPC:** replace `/ipc/listen` polling with server-sent events or WebSockets (`ore-rpc` already includes `StreamManager` and `websocket_stream_handler` for binary tool streams).
- [ ] **SDK bridge for `ore-ld`:** let Python and JS agents invoke `.wasi.so` plugins or kernel RPC actors seamlessly through native C bridges (`_ore`, `__ore__`).
- [ ] **Framework adapters:** integrations for common agent frameworks such as LangChain, AutoGen, and CrewAI.

## Phase 6: Beyond one machine

⬜ Exploratory ideas. Design discussion is welcome before any code.

- [ ] **Lazy model mounting:** stream model byte ranges from the Hugging Face Hub on demand instead of downloading whole files first.
- [ ] **Local compute mesh:** pool GPUs across machines on a LAN into one scheduler.
- [ ] **Cloud fallback:** when local capacity is exhausted, route a request to a remote API, with manifest opt-in and PII redaction applied first.
- [ ] **Multi-GPU scheduling** on a single host.

---

## Contributing

Pick any unchecked item and open an issue to discuss the design before sending a large PR. The **Phase 4** items are the most valuable right now, and several of them (tests, benchmarks) are good first contributions.

See [CONTRIBUTING.md](CONTRIBUTING.md), or join us on [Discord](https://discord.com/channels/1477053099494342755/1477053558879686737) in `#dev-core`.
