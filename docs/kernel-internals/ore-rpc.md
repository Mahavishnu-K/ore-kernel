# ORE-RPC & Stateful Actors (`ore-rpc`)

> Shared-nothing cross-sandbox RPC via kernel-mediated `memcpy`, stateful Wasmtime actors with bounded mailboxes, token-bucket rate limiting, and parallel multi-core fan-out.

**Source:** [`ore-core/src/rpc/`](../../ore-core/src/rpc/) · Sandbox host: [`ore-core/src/sandbox/mod.rs`](../../ore-core/src/sandbox/mod.rs), [`shims.rs`](../../ore-core/src/sandbox/shims.rs) · HTTP Gateway: [`ore-server/src/handlers/rpc.rs`](../../ore-server/src/handlers/rpc.rs)

---

## Overview

Ore gives WebAssembly tools two ways to compose:

- **`ore-ld` (Memory Fusion)** loads a `.wasi.so` plugin **into the host's own linear memory** for pointer-level sharing (no isolation between host and plugin; C/C++/Rust/Zig only).
- **`ore-rpc`** keeps every tool in its **own isolated Wasmtime `Store` and `Memory`** (shared-nothing) and moves raw bytes between them through the kernel's `RpcMemcpy` bridge—avoiding TCP/IP sockets and mandatory JSON serialization, with automatic `STDIN`/`STDOUT` fallback for ordinary WASI binaries.

`ore-rpc` supports:

1. **Stateless one-shot RPC** (`POST /rpc` with `X-Tool-Name`, or `ore_rpc_call` from inside a guest) with progressive fallback to WASI `STDIN`/`STDOUT` if the target lacks `ore_alloc`.
2. **Persistent Stateful Actors** (`POST /rpc/spawn` → `ore://local/res/<uuid>`, called via `X-Resource-URI`, closed via `DELETE /rpc/res/:id` or swept by Idle-TTL GC).
3. **Multi-route dispatch** (`ore_rpc_handler`) using a 2-byte length-prefixed route envelope so one cartridge can expose many endpoints.
4. **Multi-core parallel fan-out** (`RpcManager::execute_parallel`) bounded by `[rpc_limits].max_concurrent_processes`.
5. **Distributed `ore://` / `http(s)://` routing** over `POST /rpc`, checked against the caller's `[network]` egress rules and `inject_headers` secrets.

---

## Module Layout

| File | Role |
|---|---|
| [`mod.rs`](../../ore-core/src/rpc/mod.rs) | Re-exports `RpcManager`, `RpcMemcpy`, `LeaseManager`, `CapabilityUri`, `ResourceLease`, `RpcRateLimiter`, `RpcRateLimitError`, `ERR_RPC_RATE_LIMITED` |
| [`manager.rs`](../../ore-core/src/rpc/manager.rs) | `RpcManager`: actor mailboxes, `route_call`, `execute_parallel`, remote HTTP node calls, process tracking |
| [`lease.rs`](../../ore-core/src/rpc/lease.rs) | `CapabilityUri` parser/formatter, `ActorLease` (`ResourceLease`), `LeaseManager` (Touch-on-Call, RAII drop, Idle-TTL sweeper) |
| [`memcpy.rs`](../../ore-core/src/rpc/memcpy.rs) | `RpcMemcpy`: bounds-checked guest memory read/write, route envelope framing, batch packing/unpacking |
| [`rate_limiter.rs`](../../ore-core/src/rpc/rate_limiter.rs) | `RpcRateLimiter`: per-agent token bucket for calls/sec and bandwidth MB/sec |

---

## Data Structures

### `CapabilityUri` & `ActorLease` (`lease.rs`)

```rust
pub struct CapabilityUri {
    pub node_id: String,      // "local", "localhost", "127.0.0.1", or "<host>:<port>"
    pub resource_id: String,  // UUID v4
}

pub struct ActorLease {
    pub resource_id: String,
    pub owner_app: String,
    pub tool_name: String,
    pub idle_ttl_secs: u64,   // 0 = pinned in RAM permanently until explicitly closed
    pub last_active: Instant,
    pub in_flight: Arc<AtomicUsize>,
}
```

- Format: `ore://<node-id>/res/<uuid>` (e.g., `ore://local/res/7f8a9b2c-...`).
- `CapabilityUri::is_local()` treats `local`, `localhost`, `127.0.0.1`, `localhost:*`, and `127.0.0.1:*` (case-insensitive) as local.
- **In-flight immunity:** `LeaseManager::sweep_idle_actors` skips any actor with `idle_ttl_secs == 0` or `in_flight > 0`.

### `RpcManager` (`manager.rs`)

```rust
pub const ACTOR_MAILBOX_CAPACITY: usize = 1024;

pub struct RpcManager {
    pub leases: LeaseManager,
    pub rate_limiter: RpcRateLimiter,
    actors: DashMap<String, ActorHandle>,
    active_processes: Arc<Mutex<HashMap<u32, String>>>,
}
```

Each live Stateful Actor owns an `ActorHandle` backed by a bounded `tokio::sync::mpsc::Sender<ActorWorkItem>` (capacity `1024`) and an `in_flight: Arc<AtomicUsize>` counter protected by an RAII `InFlightGuard`.

### `LiveRpcInstance` (`sandbox/mod.rs`)

```rust
pub struct LiveRpcInstance {
    pub store: Store<OreSandboxState>,
    pub instance: Instance,
    pub fuel_limit: u64,
    pub _tmp_guard: state::TempDirGuard,
    pub _portal_guard: state::ThreadJoinGuard,
}
```

Holds the live Wasmtime `Store` and `Instance` in RAM across calls, keeping its ephemeral `/ore_tmp` directory and crypto portal thread alive until the mailbox closes.

---

## How It Works

### 1. Memory Transfer & Wire Formats (`RpcMemcpy`)

Guest cartridges export two allocator functions and return packed 64-bit `(ptr << 32) | len` handles:

```text
Guest exports:
  ore_alloc(size: u32) -> u32
  ore_free(ptr: u32, size: u32) -> ()
  <func_name>(ptr: u32, len: u32) -> u64          // direct export
  ore_rpc_handler(ptr: u32, len: u32) -> u64      // universal multi-route entrypoint
```

In `WasmSandbox::execute_rpc_on_instance`:

1. **Sovereign Fuel Refill:** Calls `live.store.set_fuel(live.fuel_limit)` before every invocation so long-lived actors never run out of fuel across calls.
2. **Route Resolution:** Checks whether the cartridge exports `func_name: (u32, u32) -> u64` directly; if not, looks up `ore_rpc_handler: (u32, u32) -> u64` and frames the payload with `RpcMemcpy::pack_route_envelope(func_name, input_data)`.
3. **Allocation & Write:** Calls `ore_alloc(input_len)` inside the target instance, copies bytes into the target linear memory via `RpcMemcpy::write_to_guest` (bounds-checked by Wasmtime `Memory::write`), and frees `input_ptr` on error.
4. **Execution & Guaranteed Free:** Invokes the target function, immediately calls `ore_free(input_ptr, input_len)`, unpacks `out_ptr = packed >> 32` and `out_len = packed & 0xFFFF_FFFF`, copies the output slice out with `RpcMemcpy::read_from_guest`, and immediately calls `ore_free(out_ptr, out_len)` so transient buffers do not leak inside persistent actors.

#### Wire Layouts (`memcpy.rs`)

- **Route Envelope (`ore_rpc_handler`):**
  ```text
  [ u16 route_len (LE) | route_name (UTF-8 bytes) | raw_payload_bytes ]
  ```
- **Parallel Batch Buffer (`ore_rpc_parallel`):**
  ```text
  [ u32 count (LE) | (u32 item_len (LE), [u8; item_len]) * count ]
  ```

### 2. Progressive Enhancement Fallback (`execute_rpc`)

When `WasmSandbox::execute_rpc` runs a stateless one-shot call:

- If the compiled module exports **`ore_alloc`** and either **`func_name`** or **`ore_rpc_handler`**, the kernel boots an instance (`boot_rpc_instance`, calling `_initialize` if present for WASI reactors) and executes via `execute_rpc_on_instance`.
- If either is missing (any standard WASI tool in Rust, Go, Python, JS, C, C++, or Zig), it transparently falls back to `WasmSandbox::execute` with `stdin = Some(input_data)` and `func_name` passed as `argv[1]` (when non-empty and not `_start`). If the output contains `KERNEL ERROR:`, it returns an error; otherwise it returns raw `stdout` bytes.

### 3. Stateful Actor Lifecycle

```text
POST /rpc/spawn (X-App-ID, X-Tool-Name)
   │
   ├─► Check can_execute_wasm, [rpc_limits] rate limit, allowed_tools
   ├─► LeaseManager::register_actor() -> ore://local/res/<uuid>
   └─► Spawn OS thread -> boot_rpc_instance() -> blocking_recv() mailbox loop
          ▲
          │ mpsc::channel (capacity 1024)
          │
POST /rpc (X-App-ID, X-Resource-URI, X-Func-Name)
   │
   ├─► in_flight.fetch_add(1) via InFlightGuard (immune from GC while queued/running)
   ├─► Send ActorWorkItem -> await oneshot reply
   └─► Touch-on-Call: LeaseManager::touch(&res_id) updates last_active

Teardown (two paths):
  · Fast Path: DELETE /rpc/res/:id (or close_actor) -> drop_lease + remove handle -> mailbox closes -> Store dropped
  · Slow Path: Background GC loop in ore-server/src/main.rs (every 60s) calls sweep_idle_actors()
               Evicts actors where idle_ttl_secs > 0, in_flight == 0, and elapsed >= idle_ttl_secs
```

### 4. Routing & Distributed Nodes (`RpcManager::route_call`)

`route_call` resolves `target` in four steps:

1. **`ore://` `CapabilityUri`:** If `uri.is_local()`, calls `call_local_actor(&uri.resource_id, ...)`. Otherwise calls `call_remote_node` at `http://<node_id>/rpc` with `X-Resource-URI`.
2. **Explicit `http://` or `https://` URL:** Extracts the tool name from the last non-empty path segment (unless `"rpc"`, in which case `"default"`) and sends `POST <scheme>://<host>[:port]/rpc` with `X-Tool-Name`.
3. **Raw UUID:** If `target` matches a live key in `self.actors`, calls `call_local_actor`.
4. **Local tool name:** Validates `ExecuteParams::is_tool_allowed` (rejecting empty names, `/`, `\`, `..`, and unlisted tools) and executes `~/.ore/tools/<target>.wasm` via `WasmSandbox::execute_rpc`.

Remote calls go through `crate::sandbox::net::fetch::check_egress("POST", ...)` using the calling agent's `[network]` rules and `allow_localhost_access` setting, and attach any configured `[[network.rules]].inject_headers` secrets.

### 5. Parallel Multi-Core Fan-Out (`execute_parallel`)

`RpcManager::execute_parallel` queries `get_host_telemetry().cpu_count.max(1)` and resolves `max_workers` via `RpcLimits::resolve_max_concurrent(host_cpus)`. It processes input payloads in slices of `max_workers` using `std::thread::scope`, invoking `route_call` concurrently on each slice and preserving output order.

### 6. Token-Bucket Rate Limiter (`RpcRateLimiter`)

`RpcRateLimiter` maintains a `DashMap<String, RpcBucket>` keyed by `app_id`. Each bucket tracks `call_tokens` and `byte_tokens`, refilling continuously from `[rpc_limits]`:

- `max_rpc_calls_per_second` (default `1000`)
- `max_rpc_bandwidth_mb_per_second` (default `500` MiB/s)

Exceeding either limit returns `RpcRateLimitError::CallsExceeded` or `RpcRateLimitError::BandwidthExceeded` (error code `ERR_RPC_RATE_LIMITED = -7`; HTTP `429 Too Many Requests` on `/rpc` and `/rpc/spawn`).

---

## Design Decisions & Current Limits

- **Shared-nothing by default:** Unlike `ore-ld`, where a buggy plugin can corrupt its host's linear memory, `ore-rpc` copies bytes across separate `Store`s so crashes or OOB accesses stay contained inside the target sandbox.
- **`--export-dynamic` by default in `ore mktool`:** `ore mktool` passes `--export-dynamic` (Rust/C/C++) or `-rdynamic --import-symbols` (Zig) for standard `.wasm` tools too, ensuring `ore_alloc`, `ore_free`, and `ore_rpc_handler` remain exported instead of being stripped by the linker.
- **Host syscall wiring status:** `ore-core/src/sandbox/shims.rs` (`register_ore_rpc`) currently registers **`env::ore_rpc_call`** for guest-to-guest calls. While guest SDKs (`ore-sys`, `ore.h`, `ore.zig`, `guests/python/_ore_module.c`, `guests/quickjs/quickjs-ore.c`) also declare `ore_rpc_spawn`, `ore_rpc_close`, and `ore_rpc_parallel`, those three host imports are not yet wrapped in `shims::register_ore_rpc` (Wasmtime's `define_unknown_imports_as_traps` stubs them as traps if called inside a guest; use the HTTP endpoints `POST /rpc/spawn` and `DELETE /rpc/res/:id` for actor lifecycle from agents).
- **Syscall rate limit & routing path:** `RpcManager::check_rate_limit` and `RpcManager::route_call` are active on the HTTP gateway (`POST /rpc`, `POST /rpc/spawn`). The in-guest `ore_rpc_call` host function in `shims.rs` currently checks `allowed_tools` and calls `execute_rpc` directly rather than delegating to `RpcManager::check_rate_limit` and `route_call`.
- **Remote node authentication:** `call_remote_node` sets `X-App-ID`, `X-Func-Name`, and `X-Tool-Name` / `X-Resource-URI`, plus any rule-bound `inject_headers`, and expects the remote node's auth header (if any) to be supplied via `inject_headers`.

---

**← Back to:** [Kernel Internals Index](./README.md)
