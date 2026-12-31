// ore.h - The Official ORE Systems SDK (Memory Fusion & ORE-RPC)

#ifndef ORE_H
#define ORE_H

#ifdef __cplusplus
extern "C" {
#endif

// PLUGIN API (Used by Developers to export functions to .wasi.so)
#ifdef __cplusplus
// If compiling C++, automatically inject extern "C" to prevent Name Mangling!
#define ORE_PLUGIN extern "C" __attribute__((visibility("default")))
#else
// Standard C compiler
#define ORE_PLUGIN __attribute__((visibility("default")))
#endif

// HOST & RPC API (Used inside .wasm Cartridges)
#ifndef ORE_PLUGIN_MODE

#include <stdlib.h>

// Raw WebAssembly Imports for ORE-LD (Memory Fusion)
__attribute__((import_module("env"), import_name("ore_dlopen")))
extern int __ore_dlopen(const char* filename, unsigned int len);

__attribute__((import_module("env"), import_name("ore_dlsym")))
extern int __ore_dlsym(int handle, const char* symbol, unsigned int len);

__attribute__((import_module("env"), import_name("ore_dlclose")))
extern int __ore_dlclose(int handle);

__attribute__((import_module("env"), import_name("ore_dlerror")))
extern int __ore_dlerror(char* buffer, unsigned int max_len);

// Raw WebAssembly Imports for ORE-RPC (Shared-Nothing Isolated Memcpy)
__attribute__((import_module("env"), import_name("ore_rpc_call")))
extern unsigned long long __ore_rpc_call(
    const char* target_ptr, unsigned int target_len,
    const char* func_ptr, unsigned int func_len,
    const void* data_ptr, unsigned int data_len
);

__attribute__((import_module("env"), import_name("ore_rpc_spawn")))
extern unsigned long long __ore_rpc_spawn(
    const char* tool_ptr, unsigned int tool_len
);

__attribute__((import_module("env"), import_name("ore_rpc_close")))
extern int __ore_rpc_close(
    const char* uri_ptr, unsigned int uri_len
);

__attribute__((import_module("env"), import_name("ore_stream_open")))
extern int __ore_stream_open(
    const char* target_ptr, unsigned int target_len
);

__attribute__((import_module("env"), import_name("ore_stream_write")))
extern int __ore_stream_write(
    unsigned int stream_id,
    const void* data_ptr,
    unsigned int data_len
);

__attribute__((import_module("env"), import_name("ore_stream_read")))
extern unsigned long long __ore_stream_read(unsigned int stream_id);

__attribute__((import_module("env"), import_name("ore_stream_close")))
extern int __ore_stream_close(unsigned int stream_id);

// ─── Raw WebAssembly Imports for Layer 7 Networking (Egress Firewall) ────────
__attribute__((import_module("ore"), import_name("fetch")))
extern int __ore_fetch(
    const char* method_ptr, unsigned int method_len,
    const char* url_ptr, unsigned int url_len,
    const char* headers_ptr, unsigned int headers_len,
    const void* body_ptr, unsigned int body_len,
    const char* filename_ptr, unsigned int filename_len
);

__attribute__((import_module("ore"), import_name("fetch_async")))
extern int __ore_fetch_async(
    const char* method_ptr, unsigned int method_len,
    const char* url_ptr, unsigned int url_len,
    const char* headers_ptr, unsigned int headers_len,
    const void* body_ptr, unsigned int body_len,
    const char* filename_ptr, unsigned int filename_len
);

// Exported Guest Allocators for ORE-RPC Hardware Memcpy
__attribute__((export_name("ore_alloc"), visibility("default")))
unsigned int ore_alloc(unsigned int size) {
    if (size == 0) return 0;
    void* ptr = malloc(size);
    return (unsigned int)(unsigned long)ptr;
}

__attribute__((export_name("ore_free"), visibility("default")))
void ore_free(unsigned int ptr, unsigned int size) {
    (void)size;
    if (ptr != 0) {
        free((void*)(unsigned long)ptr);
    }
}

// Tiny custom strlen so we don't force <string.h> dependencies on the developer
static inline unsigned int __ore_strlen(const char* str) {
    unsigned int len = 0;
    while (str[len] != '\0') len++;
    return len;
}

// ─── ORE-LD Wrappers ─────────────────────────────────────────────────────────
typedef int OrePlugin;

static inline OrePlugin ore_load(const char* plugin_name) {
    return __ore_dlopen(plugin_name, __ore_strlen(plugin_name));
}

static inline int ore_close(OrePlugin plugin) {
    return __ore_dlclose(plugin);
}

static inline int ore_error(char* buffer, unsigned int max_len) {
    return __ore_dlerror(buffer, max_len);
}

// Macro to automatically cast the function pointer and bind it to a variable
#define ORE_BIND(plugin_handle, func_name, ret_type, ...) \
    ret_type (*func_name)(__VA_ARGS__) = (ret_type (*)(__VA_ARGS__))__ore_dlsym(plugin_handle, #func_name, __ore_strlen(#func_name))

// ─── ORE-RPC Wrappers & Macros ───────────────────────────────────────────────
typedef struct {
    unsigned char* ptr;
    unsigned int len;
} OreSlice;

static inline void ore_slice_free(OreSlice s) {
    if (s.ptr != 0) {
        free(s.ptr);
    }
}

// Packs a (ptr, len) return value into a 64-bit integer for the ORE Kernel
#define ORE_RPC_PACK(ptr, len) \
    ((((unsigned long long)(unsigned int)(unsigned long)(ptr)) << 32) | ((unsigned long long)(unsigned int)(len)))

// Declares an exported C/C++ ORE-RPC function:
// Usage:
//   ORE_RPC_EXPORT(my_func, in_ptr, in_len) {
//       ...
//       return ORE_RPC_PACK(out_ptr, out_len);
//   }
#ifdef __cplusplus
#define ORE_RPC_EXPORT(func_name, ptr_arg, len_arg) \
    extern "C" __attribute__((export_name(#func_name), visibility("default"))) \
    unsigned long long func_name(const unsigned char* ptr_arg, unsigned int len_arg)
#else
#define ORE_RPC_EXPORT(func_name, ptr_arg, len_arg) \
    __attribute__((export_name(#func_name), visibility("default"))) \
    unsigned long long func_name(const unsigned char* ptr_arg, unsigned int len_arg)
#endif

static inline OreSlice ore_rpc_call(
    const char* target,
    const char* func_name,
    const void* data,
    unsigned int data_len
) {
    unsigned long long packed = __ore_rpc_call(
        target, __ore_strlen(target),
        func_name, __ore_strlen(func_name),
        data, data_len
    );
    OreSlice out;
    out.ptr = (unsigned char*)(unsigned long)(unsigned int)(packed >> 32);
    out.len = (unsigned int)(packed & 0xFFFFFFFFULL);
    return out;
}

static inline OreSlice ore_rpc_spawn(const char* tool_name) {
    unsigned long long packed = __ore_rpc_spawn(tool_name, __ore_strlen(tool_name));
    OreSlice out;
    out.ptr = (unsigned char*)(unsigned long)(unsigned int)(packed >> 32);
    out.len = (unsigned int)(packed & 0xFFFFFFFFULL);
    return out;
}

static inline int ore_rpc_close_uri(const char* uri, unsigned int uri_len) {
    return __ore_rpc_close(uri, uri_len);
}

static inline int ore_stream_open(const char* target) {
    return __ore_stream_open(target, __ore_strlen(target));
}

static inline int ore_stream_write(int stream_id, const void* data, unsigned int data_len) {
    return __ore_stream_write((unsigned int)stream_id, data, data_len);
}

static inline OreSlice ore_stream_read(int stream_id) {
    unsigned long long packed = __ore_stream_read((unsigned int)stream_id);
    OreSlice out;
    out.ptr = (unsigned char*)(unsigned long)(unsigned int)(packed >> 32);
    out.len = (unsigned int)(packed & 0xFFFFFFFFULL);
    return out;
}

static inline int ore_stream_close(int stream_id) {
    return __ore_stream_close((unsigned int)stream_id);
}

// ─── Network Wrappers ────────────────────────────────────────────────────────
// Executes a synchronous HTTP request and streams the response to VFS /ore_tmp/<filename>
static inline int ore_fetch(
    const char* method, 
    const char* url, 
    const char* headers,
    const void* body, 
    unsigned int body_len, 
    const char* filename
) {
    return __ore_fetch(
        method, __ore_strlen(method),
        url, __ore_strlen(url),
        headers ? headers : "", headers ? __ore_strlen(headers) : 0,
        body ? body : "", body_len,
        filename, __ore_strlen(filename)
    );
}

// Executes an asynchronous HTTP request (returns 0 instantly, streams to VFS in background)
static inline int ore_fetch_async(
    const char* method, 
    const char* url, 
    const char* headers,
    const void* body, 
    unsigned int body_len, 
    const char* filename
) {
    return __ore_fetch_async(
        method, __ore_strlen(method),
        url, __ore_strlen(url),
        headers ? headers : "", headers ? __ore_strlen(headers) : 0,
        body ? body : "", body_len,
        filename, __ore_strlen(filename)
    );
}


#endif // ORE_PLUGIN_MODE

#ifdef __cplusplus
}
#endif

#endif // ORE_H