//! ORE-RPC: Remote Procedure Call & Stateful Actor SDK for Isolated WebAssembly Sandboxes.
//!
//! Enables Sandbox A to invoke functions in Sandbox B (or a persistent Stateful Actor)
//! using direct Kernel `memcpy`, with automatic WASI `STDIN`/`STDOUT` fallback when
//! invoked via `POST /execute`.

use std::boxed::Box;
use std::string::String;
use std::vec;
use std::vec::Vec;

/// Allocates an exact-sized byte buffer inside this Sandbox for the ORE Kernel to `memcpy` into.
#[unsafe(no_mangle)]
pub extern "C" fn ore_alloc(size: u32) -> u32 {
    if size == 0 {
        return 0;
    }
    let boxed: Box<[u8]> = vec![0u8; size as usize].into_boxed_slice();
    Box::into_raw(boxed) as *mut u8 as u32
}

/// Frees a byte buffer previously allocated by `ore_alloc` or `pack_output_bytes`.
#[unsafe(no_mangle)]
pub extern "C" fn ore_free(ptr: u32, size: u32) {
    if ptr == 0 || size == 0 {
        return;
    }
    unsafe {
        let slice_ptr = core::ptr::slice_from_raw_parts_mut(ptr as *mut u8, size as usize);
        let _ = Box::from_raw(slice_ptr);
    }
}

/// Converts an owned `Vec<u8>` into an exact-capacity boxed slice and packs `(ptr << 32) | len`
/// so the ORE Kernel can read it and free it safely via `ore_free`.
#[inline]
pub fn pack_output_bytes(bytes: Vec<u8>) -> u64 {
    if bytes.is_empty() {
        return 0;
    }
    let boxed = bytes.into_boxed_slice();
    let len = boxed.len() as u64;
    let ptr = Box::into_raw(boxed) as *mut u8 as u64;
    (ptr << 32) | len
}

/// Reclaims a buffer that the ORE Kernel allocated inside *our* Sandbox via `ore_alloc`
/// and returned as a packed `(ptr << 32) | len`.
#[inline]
unsafe fn take_kernel_buffer(packed: u64) -> Vec<u8> {
    let out_ptr = (packed >> 32) as u32;
    let out_len = (packed & 0xFFFF_FFFF) as u32;
    if out_ptr == 0 || out_len == 0 {
        return Vec::new();
    }
    let slice_ptr = core::ptr::slice_from_raw_parts_mut(out_ptr as *mut u8, out_len as usize);
    let boxed = unsafe { Box::from_raw(slice_ptr) };
    boxed.into_vec()
}

// ─── RAW KERNEL SYSCALL IMPORTS ──────────────────────────────────────────────

#[link(wasm_import_module = "env")]
unsafe extern "C" {
    pub fn ore_rpc_call(
        target_ptr: *const u8,
        target_len: u32,
        func_name_ptr: *const u8,
        func_name_len: u32,
        data_ptr: *const u8,
        data_len: u32,
    ) -> u64;

    pub fn ore_rpc_spawn(tool_name_ptr: *const u8, tool_name_len: u32) -> u64;

    pub fn ore_rpc_close(uri_ptr: *const u8, uri_len: u32) -> i32;

    pub fn ore_rpc_parallel(
        target_ptr: *const u8,
        target_len: u32,
        func_name_ptr: *const u8,
        func_name_len: u32,
        batch_ptr: *const u8,
        batch_len: u32,
    ) -> u64;
}

// ─── WIRE ENVELOPE & BATCH HELPERS ───────────────────────────────────────────

/// Unpacks a framed `ore_rpc_handler` envelope:
/// `[ 2 bytes: route_len (u16 LE) | route_name UTF-8 | payload ]`
pub fn unpack_route_envelope(frame: &[u8]) -> Option<(&str, &[u8])> {
    if frame.len() < 2 {
        return None;
    }
    let route_len = u16::from_le_bytes([frame[0], frame[1]]) as usize;
    if frame.len() < 2 + route_len {
        return None;
    }
    let route = core::str::from_utf8(&frame[2..2 + route_len]).ok()?;
    Some((route, &frame[2 + route_len..]))
}

fn pack_batch(items: &[Vec<u8>]) -> Vec<u8> {
    let total_payload: usize = items.iter().map(|b| 4 + b.len()).sum();
    let mut out = Vec::with_capacity(4 + total_payload);
    out.extend_from_slice(&(items.len() as u32).to_le_bytes());
    for item in items {
        out.extend_from_slice(&(item.len() as u32).to_le_bytes());
        out.extend_from_slice(item);
    }
    out
}

fn unpack_batch(buf: &[u8]) -> Result<Vec<Vec<u8>>, &'static str> {
    if buf.len() < 4 {
        return Err("Invalid parallel RPC batch response header");
    }
    let count = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let mut cursor = 4usize;
    let mut out = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        if cursor + 4 > buf.len() {
            return Err("Truncated item length in parallel RPC response");
        }
        let len = u32::from_le_bytes([
            buf[cursor],
            buf[cursor + 1],
            buf[cursor + 2],
            buf[cursor + 3],
        ]) as usize;
        cursor += 4;
        if cursor + len > buf.len() {
            return Err("Truncated item payload in parallel RPC response");
        }
        out.push(buf[cursor..cursor + len].to_vec());
        cursor += len;
    }
    Ok(out)
}

// ─── STATELESS & UNIVERSAL RPC CALL APIS ─────────────────────────────────────

/// Calls an isolated WASM Sandbox or Stateful Actor URI with a raw byte slice (`&[u8]`).
/// Ideal for zero-serialization transfers (images, audio, tensors, custom binary frames).
pub fn call_raw(target: &str, func: &str, payload: &[u8]) -> Result<Vec<u8>, &'static str> {
    let packed = unsafe {
        ore_rpc_call(
            target.as_ptr(),
            target.len() as u32,
            func.as_ptr(),
            func.len() as u32,
            payload.as_ptr(),
            payload.len() as u32,
        )
    };

    if packed == 0 {
        return Err("RPC call failed or was rate-limited inside ORE Kernel");
    }

    Ok(unsafe { take_kernel_buffer(packed) })
}

/// Calls an isolated WASM Sandbox or Stateful Actor using universal JSON serialization.
/// Works seamlessly across Python, TypeScript/JS, Go, Zig, C++, and Rust.
pub fn call_json<T: serde::Serialize, R: serde::de::DeserializeOwned>(
    target: &str,
    func: &str,
    payload: &T,
) -> Result<R, &'static str> {
    let input_bytes =
        serde_json::to_vec(payload).map_err(|_| "Failed to serialize JSON RPC payload")?;
    let out_bytes = call_raw(target, func, &input_bytes)?;
    serde_json::from_slice(&out_bytes).map_err(|_| "Failed to deserialize JSON RPC response")
}

/// Calls an isolated Rust WASM Sandbox using compact Bincode serialization.
pub fn call_bincode<T: serde::Serialize, R: serde::de::DeserializeOwned>(
    target: &str,
    func: &str,
    payload: &T,
) -> Result<R, &'static str> {
    let input_bytes =
        bincode::serialize(payload).map_err(|_| "Failed to serialize Bincode RPC payload")?;
    let out_bytes = call_raw(target, func, &input_bytes)?;
    bincode::deserialize(&out_bytes).map_err(|_| "Failed to deserialize Bincode RPC response")
}

/// Alias for `call_bincode` (backward-compatible default for Rust-to-Rust typed RPC).
pub fn call_rpc<T: serde::Serialize, R: serde::de::DeserializeOwned>(
    tool: &str,
    func: &str,
    payload: &T,
) -> Result<R, &'static str> {
    call_bincode(tool, func, payload)
}

/// Multi-Core Parallel Fan-Out (`ore_rpc_parallel`):
/// Submits `payloads` in a single syscall; the ORE Kernel fans them out in parallel across
/// all physical CPU cores (`max_concurrent_processes`) and returns the results in order.
pub fn call_parallel_raw(
    target: &str,
    func: &str,
    payloads: &[Vec<u8>],
) -> Result<Vec<Vec<u8>>, &'static str> {
    if payloads.is_empty() {
        return Ok(Vec::new());
    }
    let batch_in = pack_batch(payloads);
    let packed = unsafe {
        ore_rpc_parallel(
            target.as_ptr(),
            target.len() as u32,
            func.as_ptr(),
            func.len() as u32,
            batch_in.as_ptr(),
            batch_in.len() as u32,
        )
    };
    if packed == 0 {
        return Err("Parallel RPC call failed or was rate-limited inside ORE Kernel");
    }
    let batch_out = unsafe { take_kernel_buffer(packed) };
    unpack_batch(&batch_out)
}

/// Multi-Core Parallel Fan-Out with automatic JSON serialization/deserialization.
pub fn call_parallel_json<T: serde::Serialize, R: serde::de::DeserializeOwned>(
    target: &str,
    func: &str,
    payloads: &[T],
) -> Result<Vec<R>, &'static str> {
    let mut raw_items = Vec::with_capacity(payloads.len());
    for item in payloads {
        raw_items.push(
            serde_json::to_vec(item)
                .map_err(|_| "Failed to serialize item for parallel JSON RPC")?,
        );
    }
    let raw_outputs = call_parallel_raw(target, func, &raw_items)?;
    let mut results = Vec::with_capacity(raw_outputs.len());
    for out in &raw_outputs {
        results.push(
            serde_json::from_slice(out)
                .map_err(|_| "Failed to deserialize item from parallel JSON RPC")?,
        );
    }
    Ok(results)
}

// ─── STATEFUL ACTOR RAII HANDLE (`ore://local/res/<uuid>`) ───────────────────

/// An RAII handle to a live, persistent Stateful Actor instance managed by `RpcManager`.
/// Automatically sends `ore_rpc_close` to reclaim the Actor's RAM when dropped.
pub struct Actor {
    uri: String,
}

impl Actor {
    /// Spawns a persistent Stateful Actor from `~/.ore/tools/{tool_name}.wasm` and returns its handle.
    pub fn spawn(tool_name: &str) -> Result<Self, &'static str> {
        let packed = unsafe { ore_rpc_spawn(tool_name.as_ptr(), tool_name.len() as u32) };
        if packed == 0 {
            return Err("Failed to spawn Stateful Actor in ORE Kernel");
        }
        let uri_bytes = unsafe { take_kernel_buffer(packed) };
        let uri = String::from_utf8(uri_bytes).map_err(|_| "Invalid UTF-8 in Capability URI")?;
        Ok(Self { uri })
    }

    /// Wraps an existing Capability URI (`ore://...`) without spawning a new instance.
    /// Note: Dropping a borrowed/wrapped URI will also close it unless `into_uri()` is called.
    pub fn from_uri(uri: impl Into<String>) -> Self {
        Self { uri: uri.into() }
    }

    /// Returns the Actor's Capability URI (e.g., `ore://local/res/7f8a9b2c-...`).
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// Consumes the `Actor` handle without closing the remote resource, returning its URI string.
    pub fn into_uri(mut self) -> String {
        core::mem::take(&mut self.uri)
    }

    /// Invokes a route/function on this Stateful Actor with raw bytes (`&[u8]`).
    pub fn call_raw(&self, func: &str, payload: &[u8]) -> Result<Vec<u8>, &'static str> {
        call_raw(&self.uri, func, payload)
    }

    /// Invokes a route/function on this Stateful Actor using universal JSON serialization.
    pub fn call_json<T: serde::Serialize, R: serde::de::DeserializeOwned>(
        &self,
        func: &str,
        payload: &T,
    ) -> Result<R, &'static str> {
        call_json(&self.uri, func, payload)
    }

    /// Invokes a route/function on this Stateful Actor using Bincode serialization.
    pub fn call_bincode<T: serde::Serialize, R: serde::de::DeserializeOwned>(
        &self,
        func: &str,
        payload: &T,
    ) -> Result<R, &'static str> {
        call_bincode(&self.uri, func, payload)
    }

    /// Explicitly closes the Stateful Actor and reclaims its RAM immediately.
    pub fn close(mut self) -> Result<(), &'static str> {
        if self.uri.is_empty() {
            return Ok(());
        }
        let res = unsafe { ore_rpc_close(self.uri.as_ptr(), self.uri.len() as u32) };
        self.uri.clear();
        if res == 0 {
            Ok(())
        } else {
            Err("Failed to close Stateful Actor")
        }
    }
}

impl Drop for Actor {
    fn drop(&mut self) {
        if !self.uri.is_empty() {
            unsafe {
                let _ = ore_rpc_close(self.uri.as_ptr(), self.uri.len() as u32);
            }
        }
    }
}

// ─── EXPORT & ROUTER MACROS ──────────────────────────────────────────────────

/// Exports a typed Bincode RPC function.
#[macro_export]
macro_rules! ore_rpc_export {
    (
        fn $name:ident($arg:ident: $arg_ty:ty) -> $ret_ty:ty {
            $($body:tt)*
        }
    ) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(ptr: u32, len: u32) -> u64 {
            let slice = if ptr == 0 || len == 0 {
                &[]
            } else {
                unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) }
            };

            let $arg: $arg_ty = bincode::deserialize(slice).expect("RPC Bincode deserialize failed");
            let result: $ret_ty = { $($body)* };
            let out_bytes = bincode::serialize(&result).expect("RPC Bincode serialize failed");
            $crate::rpc::pack_output_bytes(out_bytes)
        }
    };
}

/// Exports a raw byte-slice RPC function (`fn(&[u8]) -> Vec<u8>`).
#[macro_export]
macro_rules! ore_rpc_export_raw {
    (
        fn $name:ident($arg:ident: &[u8]) -> Vec<u8> {
            $($body:tt)*
        }
    ) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(ptr: u32, len: u32) -> u64 {
            let $arg: &[u8] = if ptr == 0 || len == 0 {
                &[]
            } else {
                unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) }
            };
            let out_bytes: std::vec::Vec<u8> = { $($body)* };
            $crate::rpc::pack_output_bytes(out_bytes)
        }
    };
}

/// Exports a universal JSON-typed RPC function (callable from Python, JS/TS, Go, Zig, C++, Rust).
#[macro_export]
macro_rules! ore_rpc_export_json {
    (
        fn $name:ident($arg:ident: $arg_ty:ty) -> $ret_ty:ty {
            $($body:tt)*
        }
    ) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(ptr: u32, len: u32) -> u64 {
            let slice = if ptr == 0 || len == 0 {
                &[]
            } else {
                unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) }
            };

            let $arg: $arg_ty = serde_json::from_slice(slice).expect("RPC JSON deserialize failed");
            let result: $ret_ty = { $($body)* };
            let out_bytes = serde_json::to_vec(&result).expect("RPC JSON serialize failed");
            $crate::rpc::pack_output_bytes(out_bytes)
        }
    };
}

/// Universal ORE-RPC Multi-Route Entrypoint Macro (`ore_rpc_handler` + WASI `STDIN`/`STDOUT` fallback).
///
/// Each route handler has signature `fn(&[u8]) -> Vec<u8>`.
/// Automatically generates:
/// 1. `#[unsafe(no_mangle)] pub extern "C" fn ore_rpc_handler(ptr: u32, len: u32) -> u64` for `POST /rpc` & `ore_rpc_call`.
/// 2. `pub fn ore_run_cli_fallback()` which you can call in `fn main()` so the exact same cartridge
///    also works when invoked via `POST /execute` (reading route from `argv[1]` and payload from `STDIN`).
#[macro_export]
macro_rules! ore_rpc_router {
    (
        $( $route:literal => $handler:path ),* $(,)?
    ) => {
        fn __ore_dispatch_route(route: &str, payload: &[u8]) -> std::vec::Vec<u8> {
            match route {
                $(
                    $route => $handler(payload),
                )*
                _ => {
                    let msg = std::format!("ORE_RPC_ROUTE_NOT_FOUND: {}", route);
                    msg.into_bytes()
                }
            }
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn ore_rpc_handler(ptr: u32, len: u32) -> u64 {
            let frame = if ptr == 0 || len == 0 {
                &[]
            } else {
                unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) }
            };

            if let Some((route, payload)) = $crate::rpc::unpack_route_envelope(frame) {
                let out = __ore_dispatch_route(route, payload);
                $crate::rpc::pack_output_bytes(out)
            } else {
                0
            }
        }

        /// Call this inside `fn main()` so that if the cartridge is invoked via `POST /execute`
        /// (WASI `STDIN`/`STDOUT`), it routes `argv[1]` + `STDIN` through the exact same handlers!
        pub fn ore_run_cli_fallback() {
            use std::io::{Read, Write};
            let mut args = std::env::args();
            let _bin = args.next();
            if let Some(route) = args.next() {
                let mut input = std::vec::Vec::new();
                let _ = std::io::stdin().read_to_end(&mut input);
                let out = __ore_dispatch_route(&route, &input);
                let _ = std::io::stdout().write_all(&out);
                let _ = std::io::stdout().flush();
            }
        }
    };
}

#[link(wasm_import_module = "env")]
unsafe extern "C" {
    pub fn ore_stream_open(target_ptr: *const u8, target_len: u32) -> i32;
    pub fn ore_stream_write(stream_id: u32, data_ptr: *const u8, data_len: u32) -> i32;
    pub fn ore_stream_read(stream_id: u32) -> u64;
    pub fn ore_stream_close(stream_id: u32) -> i32;
}

pub struct Stream {
    pub id: u32,
}

impl Stream {
    /// Opens a backpressured streaming connection to a target tool.
    pub fn open(target: &str) -> Result<Self, &'static str> {
        let id = unsafe { ore_stream_open(target.as_ptr(), target.len() as u32) };
        if id < 0 {
            return Err("Failed to open stream or rate limited");
        }
        Ok(Self { id: id as u32 })
    }

    /// Inherits an incoming stream ID (used inside `ore_stream_export!`).
    pub fn incoming(id: u32) -> Self {
        Self { id }
    }

    /// Writes raw bytes to the stream. Automatically blocks if the receiver is too slow.
    pub fn write(&self, data: &[u8]) -> Result<usize, &'static str> {
        let res = unsafe { ore_stream_write(self.id, data.as_ptr(), data.len() as u32) };
        if res < 0 {
            return Err("Stream closed by remote peer");
        }
        Ok(res as usize)
    }

    /// Reads the next chunk of bytes. Blocks until data arrives. Returns empty vector on EOF.
    pub fn read(&self) -> Vec<u8> {
        let packed = unsafe { ore_stream_read(self.id) };
        if packed == 0 {
            return Vec::new();
        }
        unsafe { take_kernel_buffer(packed) }
    }

    pub fn close(self) {
        unsafe {
            ore_stream_close(self.id);
        }
    }
}

/// Router macro for accepting incoming Streams.
#[macro_export]
macro_rules! ore_stream_export {
    (
        fn $name:ident($arg:ident: $crate::rpc::Stream) {
            $($body:tt)*
        }
    ) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn ore_stream_handler(stream_id: u32) {
            let $arg = $crate::rpc::Stream::incoming(stream_id);
            { $($body)* };
            // Auto-closes on drop (if we impl Drop, else manual close)
        }
    };
}
