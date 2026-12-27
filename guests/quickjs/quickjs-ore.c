#include "quickjs-ore.h"
#include <stdlib.h>
#include <string.h>
#include <stdint.h>

// Exported Guest Allocators for ORE-RPC Hardware Memcpy
__attribute__((used, export_name("ore_alloc"), visibility("default")))
uint32_t ore_alloc(uint32_t size) {
    if (size == 0) return 0;
    void* ptr = malloc((size_t)size);
    return (uint32_t)(uintptr_t)ptr;
}

__attribute__((used, export_name("ore_free"), visibility("default")))
void ore_free(uint32_t ptr, uint32_t size) {
    (void)size;
    if (ptr != 0) {
        free((void*)(uintptr_t)ptr);
    }
}

// Raw 10-parameter WebAssembly Host Imports from ORE Kernel (shims.rs)
__attribute__((import_module("ore"), import_name("fetch")))
extern int ore_fetch(
    const char* method_ptr, int method_len,
    const char* url_ptr, int url_len,
    const char* headers_ptr, int headers_len,
    const char* body_ptr, int body_len,
    const char* filename_ptr, int filename_len
);

__attribute__((import_module("ore"), import_name("fetch_async")))
extern int ore_fetch_async(
    const char* method_ptr, int method_len,
    const char* url_ptr, int url_len,
    const char* headers_ptr, int headers_len,
    const char* body_ptr, int body_len,
    const char* filename_ptr, int filename_len
);

__attribute__((import_module("env"), import_name("ore_rpc_call")))
extern uint64_t host_ore_rpc_call(
    const char* target_ptr, uint32_t target_len,
    const char* func_ptr, uint32_t func_len,
    const uint8_t* data_ptr, uint32_t data_len
);

__attribute__((import_module("env"), import_name("ore_rpc_spawn")))
extern uint64_t host_ore_rpc_spawn(
    const char* tool_ptr, uint32_t tool_len
);

__attribute__((import_module("env"), import_name("ore_rpc_close")))
extern int32_t host_ore_rpc_close(
    const char* uri_ptr, uint32_t uri_len
);

__attribute__((import_module("env"), import_name("ore_rpc_parallel")))
extern uint64_t host_ore_rpc_parallel(
    const char* target_ptr, uint32_t target_len,
    const char* func_ptr, uint32_t func_len,
    const uint8_t* batch_ptr, uint32_t batch_len
);

// Streaming Hypervisor Imports
__attribute__((import_module("env"), import_name("ore_stream_open")))
extern int32_t host_ore_stream_open(
    const char* target_ptr, uint32_t target_len
);

__attribute__((import_module("env"), import_name("ore_stream_write")))
extern int32_t host_ore_stream_write(
    uint32_t stream_id, const uint8_t* data_ptr, uint32_t data_len
);

__attribute__((import_module("env"), import_name("ore_stream_read")))
extern uint64_t host_ore_stream_read(uint32_t stream_id);

__attribute__((import_module("env"), import_name("ore_stream_close")))
extern int32_t host_ore_stream_close(uint32_t stream_id);

// Helper: extracts raw bytes from an ArrayBuffer, TypedArray (Uint8Array), or String argument
static const uint8_t* js_extract_bytes(
    JSContext *ctx,
    JSValueConst val,
    size_t *out_len,
    const char **cstr_to_free
) {
    *cstr_to_free = NULL;
    size_t byte_offset = 0, byte_len = 0, bpe = 0;

    // Check if it is a TypedArray (e.g., Uint8Array)
    JSValue ab = JS_GetTypedArrayBuffer(ctx, val, &byte_offset, &byte_len, &bpe);
    if (!JS_IsException(ab)) {
        size_t ab_size = 0;
        uint8_t *buf = JS_GetArrayBuffer(ctx, &ab_size, ab);
        JS_FreeValue(ctx, ab);
        if (buf) {
            *out_len = byte_len;
            return buf + byte_offset;
        }
    } else {
        JS_FreeValue(ctx, JS_GetException(ctx));
    }

    // Check if it is a direct ArrayBuffer
    size_t ab_size = 0;
    uint8_t *buf = JS_GetArrayBuffer(ctx, &ab_size, val);
    if (buf) {
        *out_len = ab_size;
        return buf;
    }
    JS_FreeValue(ctx, JS_GetException(ctx));

    // Fallback to UTF-8 String
    const char *str = JS_ToCStringLen(ctx, out_len, val);
    *cstr_to_free = str;
    return (const uint8_t*)str;
}


// Synchronous Bridge Function: __ore__.fetch(method, url, headers, body, filename)
static JSValue js_ore_fetch(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv) {
    if (argc < 5) {
        return JS_ThrowTypeError(ctx, "__ore__.fetch requires 5 arguments: (method, url, headers, body, filename)");
    }

    size_t method_len, url_len, headers_len, body_len, filename_len;

    const char *method = JS_ToCStringLen(ctx, &method_len, argv[0]);
    const char *url = JS_ToCStringLen(ctx, &url_len, argv[1]);
    const char *headers = JS_ToCStringLen(ctx, &headers_len, argv[2]);
    // Uses JS_ToCStringLen to protect binary bodies containing \0 bytes!
    const char *body = JS_ToCStringLen(ctx, &body_len, argv[3]);
    const char *filename = JS_ToCStringLen(ctx, &filename_len, argv[4]);

    if (!method || !url || !headers || !body || !filename) {
        if (method) JS_FreeCString(ctx, method);
        if (url) JS_FreeCString(ctx, url);
        if (headers) JS_FreeCString(ctx, headers);
        if (body) JS_FreeCString(ctx, body);
        if (filename) JS_FreeCString(ctx, filename);
        return JS_ThrowTypeError(ctx, "Failed to serialize arguments to __ore__.fetch");
    }

    int status = ore_fetch(
        method, (int)method_len,
        url, (int)url_len,
        headers, (int)headers_len,
        body, (int)body_len,
        filename, (int)filename_len
    );

    JS_FreeCString(ctx, method);
    JS_FreeCString(ctx, url);
    JS_FreeCString(ctx, headers);
    JS_FreeCString(ctx, body);
    JS_FreeCString(ctx, filename);

    return JS_NewInt32(ctx, status);
}

// Asynchronous Bridge Function: __ore__.fetchAsync(method, url, headers, body, filename)
static JSValue js_ore_fetch_async(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv) {
    if (argc < 5) {
        return JS_ThrowTypeError(ctx, "__ore__.fetchAsync requires 5 arguments: (method, url, headers, body, filename)");
    }

    size_t method_len, url_len, headers_len, body_len, filename_len;

    const char *method = JS_ToCStringLen(ctx, &method_len, argv[0]);
    const char *url = JS_ToCStringLen(ctx, &url_len, argv[1]);
    const char *headers = JS_ToCStringLen(ctx, &headers_len, argv[2]);
    const char *body = JS_ToCStringLen(ctx, &body_len, argv[3]);
    const char *filename = JS_ToCStringLen(ctx, &filename_len, argv[4]);

    if (!method || !url || !headers || !body || !filename) {
        if (method) JS_FreeCString(ctx, method);
        if (url) JS_FreeCString(ctx, url);
        if (headers) JS_FreeCString(ctx, headers);
        if (body) JS_FreeCString(ctx, body);
        if (filename) JS_FreeCString(ctx, filename);
        return JS_ThrowTypeError(ctx, "Failed to serialize arguments to __ore__.fetchAsync");
    }

    int res = ore_fetch_async(
        method, (int)method_len,
        url, (int)url_len,
        headers, (int)headers_len,
        body, (int)body_len,
        filename, (int)filename_len
    );

    JS_FreeCString(ctx, method);
    JS_FreeCString(ctx, url);
    JS_FreeCString(ctx, headers);
    JS_FreeCString(ctx, body);
    JS_FreeCString(ctx, filename);

    return JS_NewInt32(ctx, res);
}

// __ore__.rpcCall(target, func, payload) -> ArrayBuffer
static JSValue js_ore_rpc_call(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv) {
    if (argc < 3) {
        return JS_ThrowTypeError(ctx, "__ore__.rpcCall requires 3 arguments: (target, func, payload)");
    }

    size_t target_len = 0, func_len = 0, data_len = 0;
    const char *target = JS_ToCStringLen(ctx, &target_len, argv[0]);
    const char *func = JS_ToCStringLen(ctx, &func_len, argv[1]);
    const char *cstr_to_free = NULL;
    const uint8_t *data = js_extract_bytes(ctx, argv[2], &data_len, &cstr_to_free);

    if (!target || !func || !data) {
        if (target) JS_FreeCString(ctx, target);
        if (func) JS_FreeCString(ctx, func);
        if (cstr_to_free) JS_FreeCString(ctx, cstr_to_free);
        return JS_ThrowTypeError(ctx, "Invalid arguments to __ore__.rpcCall");
    }

    uint64_t packed = host_ore_rpc_call(
        target, (uint32_t)target_len,
        func, (uint32_t)func_len,
        data, (uint32_t)data_len
    );

    JS_FreeCString(ctx, target);
    JS_FreeCString(ctx, func);
    if (cstr_to_free) JS_FreeCString(ctx, cstr_to_free);

    if (packed == 0) {
        return JS_ThrowInternalError(ctx, "ORE-RPC call failed or was rate-limited by Kernel");
    }

    uint32_t out_ptr = (uint32_t)(packed >> 32);
    uint32_t out_len = (uint32_t)(packed & 0xFFFFFFFFULL);
    uint8_t *raw_ptr = (uint8_t*)(uintptr_t)out_ptr;

    JSValue ab = JS_NewArrayBufferCopy(ctx, raw_ptr, (size_t)out_len);
    ore_free(out_ptr, out_len);
    return ab;
}

// __ore__.rpcSpawn(toolName) -> string ("ore://local/res/<uuid>")
static JSValue js_ore_rpc_spawn(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv) {
    if (argc < 1) {
        return JS_ThrowTypeError(ctx, "__ore__.rpcSpawn requires 1 argument: (toolName)");
    }

    size_t tool_len = 0;
    const char *tool = JS_ToCStringLen(ctx, &tool_len, argv[0]);
    if (!tool) return JS_EXCEPTION;

    uint64_t packed = host_ore_rpc_spawn(tool, (uint32_t)tool_len);
    JS_FreeCString(ctx, tool);

    if (packed == 0) {
        return JS_ThrowInternalError(ctx, "ORE-RPC failed to spawn Stateful Actor");
    }

    uint32_t out_ptr = (uint32_t)(packed >> 32);
    uint32_t out_len = (uint32_t)(packed & 0xFFFFFFFFULL);
    const char *raw_ptr = (const char*)(uintptr_t)out_ptr;

    JSValue uri_str = JS_NewStringLen(ctx, raw_ptr, (size_t)out_len);
    ore_free(out_ptr, out_len);
    return uri_str;
}

// __ore__.rpcClose(uri) -> int
static JSValue js_ore_rpc_close(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv) {
    if (argc < 1) {
        return JS_ThrowTypeError(ctx, "__ore__.rpcClose requires 1 argument: (uri)");
    }

    size_t uri_len = 0;
    const char *uri = JS_ToCStringLen(ctx, &uri_len, argv[0]);
    if (!uri) return JS_EXCEPTION;

    int32_t res = host_ore_rpc_close(uri, (uint32_t)uri_len);
    JS_FreeCString(ctx, uri);
    return JS_NewInt32(ctx, res);
}

// __ore__.rpcParallel(target, func, packedBatchBuffer) -> ArrayBuffer
static JSValue js_ore_rpc_parallel(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv) {
    if (argc < 3) {
        return JS_ThrowTypeError(ctx, "__ore__.rpcParallel requires 3 arguments: (target, func, batchBuffer)");
    }

    size_t target_len = 0, func_len = 0, batch_len = 0;
    const char *target = JS_ToCStringLen(ctx, &target_len, argv[0]);
    const char *func = JS_ToCStringLen(ctx, &func_len, argv[1]);
    const char *cstr_to_free = NULL;
    const uint8_t *batch = js_extract_bytes(ctx, argv[2], &batch_len, &cstr_to_free);

    if (!target || !func || !batch) {
        if (target) JS_FreeCString(ctx, target);
        if (func) JS_FreeCString(ctx, func);
        if (cstr_to_free) JS_FreeCString(ctx, cstr_to_free);
        return JS_ThrowTypeError(ctx, "Invalid arguments to __ore__.rpcParallel");
    }

    uint64_t packed = host_ore_rpc_parallel(
        target, (uint32_t)target_len,
        func, (uint32_t)func_len,
        batch, (uint32_t)batch_len
    );

    JS_FreeCString(ctx, target);
    JS_FreeCString(ctx, func);
    if (cstr_to_free) JS_FreeCString(ctx, cstr_to_free);

    if (packed == 0) {
        return JS_ThrowInternalError(ctx, "ORE-RPC parallel call failed or was rate-limited");
    }

    uint32_t out_ptr = (uint32_t)(packed >> 32);
    uint32_t out_len = (uint32_t)(packed & 0xFFFFFFFFULL);
    uint8_t *raw_ptr = (uint8_t*)(uintptr_t)out_ptr;

    JSValue ab = JS_NewArrayBufferCopy(ctx, raw_ptr, (size_t)out_len);
    ore_free(out_ptr, out_len);
    return ab;
}

// __ore__.streamOpen(target) -> Int32
static JSValue js_ore_stream_open(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv) {
    if (argc < 1) {
        return JS_ThrowTypeError(ctx, "__ore__.streamOpen requires 1 argument: (target)");
    }
    size_t target_len = 0;
    const char *target = JS_ToCStringLen(ctx, &target_len, argv[0]);
    if (!target) return JS_EXCEPTION;

    int32_t id = host_ore_stream_open(target, (uint32_t)target_len);
    JS_FreeCString(ctx, target);
    return JS_NewInt32(ctx, id);
}

// __ore__.streamWrite(stream_id, buffer) -> Int32
static JSValue js_ore_stream_write(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv) {
    if (argc < 2) {
        return JS_ThrowTypeError(ctx, "__ore__.streamWrite requires 2 arguments: (streamId, data)");
    }
    
    uint32_t stream_id;
    if (JS_ToUint32(ctx, &stream_id, argv[0])) return JS_EXCEPTION;

    size_t data_len = 0;
    const char *cstr_to_free = NULL;
    // Uses our unified raw bytes extractor!
    const uint8_t *data = js_extract_bytes(ctx, argv[1], &data_len, &cstr_to_free);

    if (!data) {
        if (cstr_to_free) JS_FreeCString(ctx, cstr_to_free);
        return JS_ThrowTypeError(ctx, "Invalid data argument to __ore__.streamWrite");
    }

    int32_t res = host_ore_stream_write(stream_id, data, (uint32_t)data_len);
    
    if (cstr_to_free) JS_FreeCString(ctx, cstr_to_free);
    return JS_NewInt32(ctx, res);
}

// __ore__.streamRead(stream_id) -> ArrayBuffer
static JSValue js_ore_stream_read(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv) {
    if (argc < 1) {
        return JS_ThrowTypeError(ctx, "__ore__.streamRead requires 1 argument: (streamId)");
    }

    uint32_t stream_id;
    if (JS_ToUint32(ctx, &stream_id, argv[0])) return JS_EXCEPTION;

    uint64_t packed = host_ore_stream_read(stream_id);
    if (packed == 0) {
        // EOF
        return JS_NewArrayBufferCopy(ctx, NULL, 0); 
    }

    uint32_t out_ptr = (uint32_t)(packed >> 32);
    uint32_t out_len = (uint32_t)(packed & 0xFFFFFFFFULL);
    uint8_t *raw_ptr = (uint8_t*)(uintptr_t)out_ptr;

    JSValue ab = JS_NewArrayBufferCopy(ctx, raw_ptr, (size_t)out_len);
    ore_free(out_ptr, out_len);
    
    return ab;
}

// __ore__.streamClose(stream_id) -> Int32
static JSValue js_ore_stream_close(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv) {
    if (argc < 1) {
        return JS_ThrowTypeError(ctx, "__ore__.streamClose requires 1 argument: (streamId)");
    }

    uint32_t stream_id;
    if (JS_ToUint32(ctx, &stream_id, argv[0])) return JS_EXCEPTION;

    int32_t res = host_ore_stream_close(stream_id);
    return JS_NewInt32(ctx, res);
}

// Inject globalThis.__ore__
void js_init_ore_bridge(JSContext *ctx) {
    JSValue global_obj = JS_GetGlobalObject(ctx);
    JSValue ore_obj = JS_NewObject(ctx);

    JS_SetPropertyStr(ctx, ore_obj, "fetch", JS_NewCFunction(ctx, js_ore_fetch, "fetch", 5));
    JS_SetPropertyStr(ctx, ore_obj, "fetchAsync", JS_NewCFunction(ctx, js_ore_fetch_async, "fetchAsync", 5));
    JS_SetPropertyStr(ctx, ore_obj, "rpcCall", JS_NewCFunction(ctx, js_ore_rpc_call, "rpcCall", 3));
    JS_SetPropertyStr(ctx, ore_obj, "rpcSpawn", JS_NewCFunction(ctx, js_ore_rpc_spawn, "rpcSpawn", 1));
    JS_SetPropertyStr(ctx, ore_obj, "rpcClose", JS_NewCFunction(ctx, js_ore_rpc_close, "rpcClose", 1));
    JS_SetPropertyStr(ctx, ore_obj, "rpcParallel", JS_NewCFunction(ctx, js_ore_rpc_parallel, "rpcParallel", 3));
    JS_SetPropertyStr(ctx, ore_obj, "streamOpen", JS_NewCFunction(ctx, js_ore_stream_open, "streamOpen", 1));
    JS_SetPropertyStr(ctx, ore_obj, "streamWrite", JS_NewCFunction(ctx, js_ore_stream_write, "streamWrite", 2));
    JS_SetPropertyStr(ctx, ore_obj, "streamRead", JS_NewCFunction(ctx, js_ore_stream_read, "streamRead", 1));
    JS_SetPropertyStr(ctx, ore_obj, "streamClose", JS_NewCFunction(ctx, js_ore_stream_close, "streamClose", 1));
    JS_SetPropertyStr(ctx, global_obj, "__ore__", ore_obj);

    JS_FreeValue(ctx, global_obj);
}