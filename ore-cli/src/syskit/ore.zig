const std = @import("std");

// RAW WEBASSEMBLY IMPORTS (ORE-LD)
const ore_dlopen = @extern(
    *const fn ([*]const u8, u32) callconv(.c) i32,
    .{
        .name = "ore_dlopen",
        .linkage = .strong,
    },
);
const ore_dlsym = @extern(
    *const fn (i32, [*]const u8, u32) callconv(.c) i32,
    .{
        .name = "ore_dlsym",
        .linkage = .strong,
    },
);

const ore_dlclose = @extern(
    *const fn (i32) callconv(.c) i32,
    .{
        .name = "ore_dlclose",
        .linkage = .strong,
    },
);

const ore_dlerror = @extern(
    *const fn ([*]u8, u32) callconv(.c) i32,
    .{
        .name = "ore_dlerror",
        .linkage = .strong,
    },
);

// RAW WEBASSEMBLY IMPORTS (ORE-RPC)
const __ore_rpc_call = @extern(
    *const fn ([*]const u8, u32, [*]const u8, u32, [*]const u8, u32) callconv(.c) u64,
    .{
        .name = "ore_rpc_call",
        .linkage = .strong,
    },
);
const __ore_rpc_spawn = @extern(
    *const fn ([*]const u8, u32) callconv(.c) u64,
    .{
        .name = "ore_rpc_spawn",
        .linkage = .strong,
    },
);
const __ore_rpc_close = @extern(
    *const fn ([*]const u8, u32) callconv(.c) i32,
    .{
        .name = "ore_rpc_close",
        .linkage = .strong,
    },
);

// ─── EXPORTED GUEST ALLOCATORS FOR ORE-RPC MEMCPY ────────────────────────────
export fn ore_alloc(size: u32) u32 {
    if (size == 0) return 0;
    const slice = std.heap.wasm_allocator.alloc(u8, @as(usize, size)) catch return 0;
    return @as(u32, @intFromPtr(slice.ptr));
}

export fn ore_free(ptr: u32, size: u32) void {
    if (ptr == 0 or size == 0) return;
    const slice_ptr: [*]u8 = @ptrFromInt(@as(usize, ptr));
    std.heap.wasm_allocator.free(slice_ptr[0..@as(usize, size)]);
}

pub const OreError = error{
    PluginLoadFailed,
    SymbolNotFound,
    PluginCloseFailed,
    RpcCallFailed,
    RpcSpawnFailed,
    OutOfMemory,
};

// ERROR INSPECTION (Zero-Allocation)
var last_error_buf: [512]u8 = undefined;

/// Fetches the last human/machine-readable error string emitted by the Ore Kernel, and clears it.
/// Returns null if there was no error.
/// The returned slice points into a shared static buffer: it is only valid until the next call.
pub fn lastError() ?[]const u8 {
    const bytes = ore_dlerror(&last_error_buf, last_error_buf.len);
    if (bytes <= 0) return null;
    return last_error_buf[0..@as(usize, @intCast(bytes))];
}

// ORE-LD HOST API
pub const Plugin = struct {
    handle: i32,

    pub fn load(plugin_name: []const u8) OreError!Plugin {
        const handle = ore_dlopen(plugin_name.ptr, @as(u32, @intCast(plugin_name.len)));
        
        if (handle <= 0) {
            return error.PluginLoadFailed;
        }
        
        return Plugin{ .handle = handle };
    }

    /// Dynamically extracts the function and casts it to the exact type
    pub fn bind(self: Plugin, comptime FuncSig: type, symbol: []const u8) OreError!*const FuncSig {
        const func_idx = ore_dlsym(self.handle, symbol.ptr, @as(u32, @intCast(symbol.len)));
        
        if (func_idx <= 0) {
            return error.SymbolNotFound;
        }

        // Cast it to the requested signature.
        return @as(*const FuncSig, @ptrFromInt(@as(usize, @intCast(func_idx))));
    }

    /// Deterministically closes the plugin, poisoning its table slots in the Kernel
    pub fn close(self: *Plugin) OreError!void {
        if (self.handle > 0) {
            const res = ore_dlclose(self.handle);
            if (res != 0) return error.PluginCloseFailed;
            self.handle = 0;
        }
    }
};

// ─── ORE-RPC API (Stateless & Stateful Actors) ───────────────────────────────

/// Packs a slice allocated with `std.heap.wasm_allocator` into `(ptr << 32) | len`
/// so the ORE Kernel can copy it out and free it via `ore_free`.
pub fn packRpcReturn(slice: []const u8) u64 {
    if (slice.len == 0) return 0;
    const ptr = @as(u64, @intFromPtr(slice.ptr));
    const len = @as(u64, @intCast(slice.len));
    return (ptr << 32) | len;
}

/// Frees a byte slice returned by `rpcCall` or `Actor.call`.
pub fn freeRpcSlice(slice: []u8) void {
    if (slice.len > 0) {
        std.heap.wasm_allocator.free(slice);
    }
}

/// Calls an isolated WASM Sandbox or Stateful Actor URI via direct Kernel `memcpy`.
pub fn rpcCall(target: []const u8, func_name: []const u8, payload: []const u8) OreError![]u8 {
    const data_ptr: [*]const u8 = if (payload.len > 0) payload.ptr else "";
    const packed_res = __ore_rpc_call(
        target.ptr,
        @as(u32, @intCast(target.len)),
        func_name.ptr,
        @as(u32, @intCast(func_name.len)),
        data_ptr,
        @as(u32, @intCast(payload.len)),
    );
    if (packed_res == 0) return error.RpcCallFailed;

    const out_ptr = @as(usize, @intCast(packed_res >> 32));
    const out_len = @as(usize, @intCast(packed_res & 0xFFFF_FFFF));
    if (out_ptr == 0 or out_len == 0) return &[_]u8{};

    const raw_ptr: [*]u8 = @ptrFromInt(out_ptr);
    return raw_ptr[0..out_len];
}

/// A Stateful Actor handle (`ore://local/res/<uuid>`).
pub const Actor = struct {
    uri_buf: []u8,

    pub fn spawn(tool_name: []const u8) OreError!Actor {
        const packed_res = __ore_rpc_spawn(tool_name.ptr, @as(u32, @intCast(tool_name.len)));
        if (packed_res == 0) return error.RpcSpawnFailed;

        const out_ptr = @as(usize, @intCast(packed_res >> 32));
        const out_len = @as(usize, @intCast(packed_res & 0xFFFF_FFFF));
        if (out_ptr == 0 or out_len == 0) return error.RpcSpawnFailed;

        const raw_ptr: [*]u8 = @ptrFromInt(out_ptr);
        return Actor{ .uri_buf = raw_ptr[0..out_len] };
    }

    pub fn uri(self: Actor) []const u8 {
        return self.uri_buf;
    }

    pub fn call(self: Actor, func_name: []const u8, payload: []const u8) OreError![]u8 {
        return rpcCall(self.uri_buf, func_name, payload);
    }

    pub fn close(self: *Actor) void {
        if (self.uri_buf.len > 0) {
            _ = __ore_rpc_close(self.uri_buf.ptr, @as(u32, @intCast(self.uri_buf.len)));
            std.heap.wasm_allocator.free(self.uri_buf);
            self.uri_buf = &[_]u8{};
        }
    }
};