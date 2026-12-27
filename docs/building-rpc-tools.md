# Building ORE-RPC Tools & Stateful Actors

> Cross-sandbox RPC between isolated `.wasm` tools, multi-route handlers, and persistent Stateful Actors.

**SDKs:** [`ore-sys::rpc`](../ore-sys/src/rpc.rs) (Rust) · [`ore.h`](../ore-cli/src/syskit/ore.h) (C/C++) · [`ore.zig`](../ore-cli/src/syskit/ore.zig) (Zig) · [`OreClient`](../examples/ore_client.py) (Python HTTP)
**Kernel internals:** [ORE-RPC & Stateful Actors](./kernel-internals/ore-rpc.md)

---

## Choosing Between `ore-rpc` and `ore-ld`

| | `ore-ld` (Memory Fusion, `.wasi.so`) | `ore-rpc` (`.wasm` Tools & Actors) |
|---|---|---|
| **Isolation** | Shares host linear memory | **Shared-nothing** — separate Wasmtime `Store` and `Memory` |
| **Data transfer** | Raw pointers (zero-copy in place) | Kernel-mediated `memcpy` (`ore_alloc` / `ore_free`), or `STDIN`/`STDOUT` fallback |
| **Persistence** | Lives inside one host run | **Stateful Actors** (`ore://local/res/<uuid>`) stay warm in RAM across HTTP/RPC calls |
| **Supported languages** | Rust, C, C++, Zig | **Any tool language** (exports `ore_alloc` for binary RPC; falls back to `STDIN`/`STDOUT` otherwise) |
| **Access paths** | In-guest `ore_dlopen` / `ore_dlsym` | HTTP (`POST /rpc`, `POST /rpc/spawn`, `DELETE /rpc/res/:id`), WebSocket (`websocket_stream_handler`), and in-guest `ore_rpc_*` / `ore_stream_*` |

Use **`ore-ld`** when a trusted plugin mutates huge host buffers in place. Use **`ore-rpc`** when tools must stay isolated, expose multiple routes, hold state in RAM as an Actor, or be called over HTTP.

---

## Rust SDK (`ore-sys::rpc`)

`ore mktool` automatically enables the `host` feature of `ore-sys` (which exposes `ore_sys::rpc`), adds `serde`, `serde_json`, and `bincode`, and passes `-C link-arg=--export-dynamic` so your RPC symbols and allocators stay exported.

> Note: `ore-sys` compiled with `features = ["plugin"]` (`--shared` for `ore-ld`) disables `rpc` (`#[cfg(not(feature = "plugin"))]`).

### 1. Exporting a Multi-Route Cartridge (`ore_rpc_router!`)

`ore_rpc_router!` generates `ore_rpc_handler(ptr, len) -> u64` for `POST /rpc` and `ore_rpc_call`, plus `ore_run_cli_fallback()` so the exact same `.wasm` binary works via `POST /execute` (`argv[1]` + `STDIN`):

```rust
use ore_sys::ore_rpc_router;

// Re-export `ore_alloc` and `ore_free` from ore_sys::rpc so the kernel can memcpy into us.
pub use ore_sys::rpc::{ore_alloc, ore_free};

fn ping(payload: &[u8]) -> Vec<u8> {
    let mut out = b"pong: ".to_vec();
    out.extend_from_slice(payload);
    out
}

fn upper(payload: &[u8]) -> Vec<u8> {
    String::from_utf8_lossy(payload).to_uppercase().into_bytes()
}

ore_rpc_router! {
    "ping" => ping,
    "upper" => upper,
}

fn main() {
    ore_run_cli_fallback();
}
```

### 2. Exporting Single Functions Directly

If you don't need the multi-route dispatcher, `ore-sys::rpc` provides three macros:

- **`ore_rpc_export_raw!`**: raw byte slices (`fn name(arg: &[u8]) -> Vec<u8>`).
- **`ore_rpc_export_json!`**: universal JSON types (`fn name(arg: ArgType) -> RetType`), callable from Python, JS/TS, Go, Zig, C/C++, or Rust.
- **`ore_rpc_export!`**: compact Bincode types (`fn name(arg: ArgType) -> RetType`) for Rust-to-Rust calls.

```rust
use ore_sys::{ore_rpc_export_json, ore_rpc_export_raw};
use serde::{Deserialize, Serialize};
pub use ore_sys::rpc::{ore_alloc, ore_free};

#[derive(Deserialize)]
struct AddReq { a: i64, b: i64 }

#[derive(Serialize)]
struct AddResp { sum: i64 }

ore_rpc_export_json! {
    fn add(req: AddReq) -> AddResp {
        AddResp { sum: req.a + req.b }
    }
}

ore_rpc_export_raw! {
    fn echo(data: &[u8]) -> Vec<u8> {
        data.to_vec()
    }
}

fn main() {}
```

### 3. Calling Other Tools, Actors & Parallel Batches from Rust

```rust
use ore_sys::rpc::{self, Actor};

// Raw bytes
let bytes = rpc::call_raw("echo_tool", "echo", b"hello")?;

// Universal JSON
let resp: AddResp = rpc::call_json("math_tool", "add", &AddReq { a: 2, b: 3 })?;

// Bincode (Rust-to-Rust; `call_rpc` is an alias for `call_bincode`)
let out: MyResp = rpc::call_bincode("rust_worker", "process", &my_req)?;

// Multi-core parallel fan-out across host CPU cores
let batch = vec![AddReq { a: 1, b: 2 }, AddReq { a: 3, b: 4 }];
let sums: Vec<AddResp> = rpc::call_parallel_json("math_tool", "add", &batch)?;

// Stateful Actor (persists in RAM; Drop calls `ore_rpc_close` automatically)
let actor = Actor::spawn("counter_actor")?;
let r1: Vec<u8> = actor.call_raw("increment", b"1")?;
actor.close()?;
```

All four host syscalls (`ore_rpc_call`, `ore_rpc_spawn`, `ore_rpc_close`, `ore_rpc_parallel`) are registered in `ore-core/src/sandbox/shims.rs` and enforce `[rpc_limits]` rate limiting.

### 4. Full-Duplex Streaming (`Stream` & `ore_stream_export!`)

For continuous bidirectional byte streams (e.g., audio/video chunks, token pipes, or WebSocket-backed services) with automatic 1 MiB chunking and 16-slot backpressure:

```rust
// Target cartridge (callee): exports `ore_stream_handler(stream_id: u32)`
use ore_sys::ore_stream_export;
use ore_sys::rpc::Stream;
pub use ore_sys::rpc::{ore_alloc, ore_free};

ore_stream_export! {
    fn echo_stream(stream: Stream) {
        loop {
            let chunk = stream.read();
            if chunk.is_empty() {
                break; // EOF
            }
            let _ = stream.write(&chunk);
        }
        stream.close();
    }
}
```

```rust
// Caller cartridge: opens a paired stream to `echo_stream_tool`
use ore_sys::rpc::Stream;

let s = Stream::open("echo_stream_tool")?;
s.write(b"chunk-1")?;
let reply = s.read();
s.close();
```

In guest Python (`_ore`) and JavaScript (`__ore__`), the matching C bridge methods are `_ore.stream_open/stream_write/stream_read/stream_close` and `__ore__.streamOpen/streamWrite/streamRead/streamClose`.

> **Note:** `ore-core/src/sandbox/mod.rs` currently registers `register_ore_stream` inside `boot_rpc_instance` (used by `execute_rpc`, `spawn_actor`, and `websocket_stream_handler`), and not yet inside `WasmSandbox::execute` (`/execute`).

---

## C and C++ (`ore.h`)

`ore mktool` automatically injects `ore.h` and passes `-Wl,--export-dynamic` for standard C/C++ tools. Including `<ore.h>` automatically exports `ore_alloc` and `ore_free` (unless `ORE_PLUGIN_MODE` is set via `--shared`).

```c
#include <stdio.h>
#include <string.h>
#include <ore.h>

// Export an RPC function: (const unsigned char* in_ptr, unsigned int in_len) -> u64
ORE_RPC_EXPORT(reverse_bytes, in_ptr, in_len) {
    unsigned char* out = (unsigned char*)malloc(in_len);
    for (unsigned int i = 0; i < in_len; i++) {
        out[i] = in_ptr[in_len - 1 - i];
    }
    return ORE_RPC_PACK(out, in_len); // Kernel reads `out` and calls `ore_free`
}

int main() {
    // Call another sandboxed tool via kernel memcpy
    const char* msg = "hello";
    OreSlice reply = ore_rpc_call("echo_tool", "echo", msg, strlen(msg));
    if (reply.ptr != NULL) {
        printf("Reply (%u bytes): %.*s\n", reply.len, (int)reply.len, reply.ptr);
        ore_slice_free(reply);
    }
    return 0;
}
```

### C/C++ RPC API (`ore.h`)

| Symbol | Purpose |
|---|---|
| `ORE_RPC_EXPORT(name, ptr_arg, len_arg)` | Declares an exported RPC function (`extern "C"` in C++) returning `unsigned long long` |
| `ORE_RPC_PACK(ptr, len)` | Packs `(ptr << 32) \| len` for return to the kernel |
| `ore_rpc_call(target, func, data, len) -> OreSlice` | Calls `func` on `target`; returns `{ ptr, len }` allocated in the caller |
| `ore_slice_free(slice)` | Frees the buffer returned in an `OreSlice` |
| `ore_rpc_spawn(tool_name) -> OreSlice` | Declares `env::ore_rpc_spawn` import |
| `ore_rpc_close_uri(uri, uri_len) -> int` | Declares `env::ore_rpc_close` import |

---

## Zig (`ore.zig`)

For standard Zig builds (`ore mktool tool.zig`), `ore mktool` injects `ore.zig` as module `ore_sys` and passes `-rdynamic --import-symbols`. Importing `@import("ore_sys")` exports `ore_alloc` and `ore_free`.

```zig
const std = @import("std");
const ore = @import("ore_sys");

export fn double_len(ptr: [*]const u8, len: u32) u64 {
    _ = ptr;
    const msg = std.fmt.allocPrint(std.heap.wasm_allocator, "len*2={}", .{len * 2}) catch return 0;
    return ore.packRpcReturn(msg); // Kernel copies out and calls ore_free
}

pub fn main() !void {
    const reply = try ore.rpcCall("echo_tool", "echo", "hello from zig");
    defer ore.freeRpcSlice(reply);
    std.debug.print("Reply: {s}\n", .{reply});
}
```

---

## Calling Stateful Actors over HTTP (`OreClient`)

For agents running on the host (Python, JS, or any HTTP client), [`examples/ore_client.py`](../examples/ore_client.py) wraps the HTTP endpoints (`POST /rpc/spawn`, `POST /rpc`, `DELETE /rpc/res/:id`):

```python
from ore_client import OreClient

ore = OreClient()

# 1. Stateless one-shot RPC
res = ore.rpc("my_agent", "math_tool", "add", b'{"a": 2, "b": 3}')

# 2. Persistent Stateful Actor in RAM
uri = ore.rpc_spawn("my_agent", "counter_actor")   # e.g. "ore://local/res/..."
try:
    r1 = ore.rpc("my_agent", uri, "increment", b"1")
    r2 = ore.rpc("my_agent", uri, "increment", b"1")
finally:
    ore.rpc_close(uri)  # Immediate RAII drop (otherwise swept after actor_idle_ttl_secs)
```

---

## Compiling & Manifest Permissions

1. **Compile your cartridge** (no `--host` or `--shared` needed unless you also load `ore-ld` plugins):
   ```bash
   ore mktool my_rpc_tool.rs    # → ~/.ore/tools/my_rpc_tool.wasm
   ```
2. **Allow the tool and configure `[rpc_limits]`** in `manifests/<app_id>.toml` (or run `ore manifest <app_id>` and select **RPC**):
   ```toml
   [execution]
   can_execute_wasm = true
   allowed_tools = ["math_tool", "counter_actor"]

   [rpc_limits]
   max_rpc_calls_per_second = 1000
   max_rpc_bandwidth_mb_per_second = 500
   max_concurrent_processes = "auto"
   actor_idle_ttl_secs = 300
   ```

See [Manifest Reference → `[rpc_limits]`](./manifest-reference.md#rpc_limits) and [API Reference → RPC Routes](./api-reference.md#rpc-routes).

---

**← Back to:** [Documentation Index](./README.md)
