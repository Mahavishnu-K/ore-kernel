// _ore_module.c - Embedded directly into system-py.wasm
#define PY_SSIZE_T_CLEAN
#include <Python.h>
#include <stdlib.h>
#include <stdint.h>

// Exported Guest Allocators for ORE-RPC Hardware Memcpy
__attribute__((export_name("ore_alloc"), visibility("default")))
uint32_t ore_alloc(uint32_t size) {
    if (size == 0) return 0;
    void* ptr = malloc((size_t)size);
    return (uint32_t)(uintptr_t)ptr;
}

__attribute__((export_name("ore_free"), visibility("default")))
void ore_free(uint32_t ptr, uint32_t size) {
    (void)size;
    if (ptr != 0) {
        free((void*)(uintptr_t)ptr);
    }
}

// Declare the raw WebAssembly Host Imports from Rust Kernel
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
    const char* data_ptr, uint32_t data_len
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
    const char* batch_ptr, uint32_t batch_len
);

// Streaming Hypervisor Imports
__attribute__((import_module("env"), import_name("ore_stream_open")))
extern int32_t host_ore_stream_open(
    const char* target_ptr, uint32_t target_len
);

__attribute__((import_module("env"), import_name("ore_stream_write")))
extern int32_t host_ore_stream_write(
    uint32_t stream_id, const char* data_ptr, uint32_t data_len
);

__attribute__((import_module("env"), import_name("ore_stream_read")))
extern uint64_t host_ore_stream_read(uint32_t stream_id);

__attribute__((import_module("env"), import_name("ore_stream_close")))
extern int32_t host_ore_stream_close(uint32_t stream_id);

// Network Syscall Wrappers

// Python Wrapper for Synchronous ore_fetch
static PyObject* py_ore_fetch(PyObject* self, PyObject* args) {
    const char *method, *url, *headers, *filename;
    Py_ssize_t method_len, url_len, headers_len, filename_len;
    Py_buffer body_buf;

    // Parses: (method: str, url: str, headers: str, body: bytes/str, filename: str)
    // s* accepts both string and raw binary bytes without copying
    if (!PyArg_ParseTuple(args, "s#s#s#s*s#", 
                          &method, &method_len, 
                          &url, &url_len, 
                          &headers, &headers_len, 
                          &body_buf, 
                          &filename, &filename_len)) {
        return NULL;
    }

    // Direct, instant CPU instruction trap to Rust! Zero polling!
    int status_code = ore_fetch(
        method, (int)method_len,
        url, (int)url_len,
        headers, (int)headers_len,
        (const char*)body_buf.buf, (int)body_buf.len,
        filename, (int)filename_len
    );

    PyBuffer_Release(&body_buf);
    return PyLong_FromLong(status_code);
}

// Python Wrapper for Asynchronous ore_fetch_async
static PyObject* py_ore_fetch_async(PyObject* self, PyObject* args) {
    const char *method, *url, *headers, *filename;
    Py_ssize_t method_len, url_len, headers_len, filename_len;
    Py_buffer body_buf;

    if (!PyArg_ParseTuple(args, "s#s#s#s*s#", 
                          &method, &method_len, 
                          &url, &url_len, 
                          &headers, &headers_len, 
                          &body_buf, 
                          &filename, &filename_len)) {
        return NULL;
    }

    int result = ore_fetch_async(
        method, (int)method_len,
        url, (int)url_len,
        headers, (int)headers_len,
        (const char*)body_buf.buf, (int)body_buf.len,
        filename, (int)filename_len
    );

    PyBuffer_Release(&body_buf);
    return PyLong_FromLong(result);
}

// ORE-RPC Syscall Wrappers (Zero-Serialization Hardware Memcpy)

// _ore.rpc_call(target: str, func: str, payload: bytes/str) -> bytes
static PyObject* py_ore_rpc_call(PyObject* self, PyObject* args) {
    const char *target, *func;
    Py_ssize_t target_len, func_len;
    Py_buffer data_buf;

    if (!PyArg_ParseTuple(args, "s#s#s*",
                          &target, &target_len,
                          &func, &func_len,
                          &data_buf)) {
        return NULL;
    }

    uint64_t packed = host_ore_rpc_call(
        target, (uint32_t)target_len,
        func, (uint32_t)func_len,
        (const char*)data_buf.buf, (uint32_t)data_buf.len
    );
    PyBuffer_Release(&data_buf);

    if (packed == 0) {
        PyErr_SetString(PyExc_RuntimeError, "ORE-RPC call failed or was rate-limited by Kernel");
        return NULL;
    }

    uint32_t out_ptr = (uint32_t)(packed >> 32);
    uint32_t out_len = (uint32_t)(packed & 0xFFFFFFFFULL);
    char* raw_ptr = (char*)(uintptr_t)out_ptr;

    PyObject* py_bytes = PyBytes_FromStringAndSize(raw_ptr, (Py_ssize_t)out_len);
    ore_free(out_ptr, out_len);
    return py_bytes;
}

// _ore.rpc_spawn(tool_name: str) -> str ("ore://local/res/<uuid>")
static PyObject* py_ore_rpc_spawn(PyObject* self, PyObject* args) {
    const char *tool;
    Py_ssize_t tool_len;

    if (!PyArg_ParseTuple(args, "s#", &tool, &tool_len)) {
        return NULL;
    }

    uint64_t packed = host_ore_rpc_spawn(tool, (uint32_t)tool_len);
    if (packed == 0) {
        PyErr_SetString(PyExc_RuntimeError, "ORE-RPC failed to spawn Stateful Actor");
        return NULL;
    }

    uint32_t out_ptr = (uint32_t)(packed >> 32);
    uint32_t out_len = (uint32_t)(packed & 0xFFFFFFFFULL);
    char* raw_ptr = (char*)(uintptr_t)out_ptr;

    PyObject* py_str = PyUnicode_FromStringAndSize(raw_ptr, (Py_ssize_t)out_len);
    ore_free(out_ptr, out_len);
    return py_str;
}

// _ore.rpc_close(uri: str) -> int (0 = closed, -1 = not found)
static PyObject* py_ore_rpc_close(PyObject* self, PyObject* args) {
    const char *uri;
    Py_ssize_t uri_len;

    if (!PyArg_ParseTuple(args, "s#", &uri, &uri_len)) {
        return NULL;
    }

    int32_t res = host_ore_rpc_close(uri, (uint32_t)uri_len);
    return PyLong_FromLong((long)res);
}

// _ore.rpc_parallel(target: str, func: str, packed_batch: bytes) -> bytes
static PyObject* py_ore_rpc_parallel(PyObject* self, PyObject* args) {
    const char *target, *func;
    Py_ssize_t target_len, func_len;
    Py_buffer batch_buf;

    if (!PyArg_ParseTuple(args, "s#s#s*",
                          &target, &target_len,
                          &func, &func_len,
                          &batch_buf)) {
        return NULL;
    }

    uint64_t packed = host_ore_rpc_parallel(
        target, (uint32_t)target_len,
        func, (uint32_t)func_len,
        (const char*)batch_buf.buf, (uint32_t)batch_buf.len
    );
    PyBuffer_Release(&batch_buf);

    if (packed == 0) {
        PyErr_SetString(PyExc_RuntimeError, "ORE-RPC parallel call failed or was rate-limited");
        return NULL;
    }

    uint32_t out_ptr = (uint32_t)(packed >> 32);
    uint32_t out_len = (uint32_t)(packed & 0xFFFFFFFFULL);
    char* raw_ptr = (char*)(uintptr_t)out_ptr;

    PyObject* py_bytes = PyBytes_FromStringAndSize(raw_ptr, (Py_ssize_t)out_len);
    ore_free(out_ptr, out_len);
    return py_bytes;
}

// _ore.stream_open(target: str) -> int
static PyObject* py_ore_stream_open(PyObject* self, PyObject* args) {
    const char *target;
    Py_ssize_t target_len;

    if (!PyArg_ParseTuple(args, "s#", &target, &target_len)) {
        return NULL;
    }

    int32_t id = host_ore_stream_open(target, (uint32_t)target_len);
    return PyLong_FromLong(id);
}

// _ore.stream_write(stream_id: int, data: bytes) -> int
static PyObject* py_ore_stream_write(PyObject* self, PyObject* args) {
    uint32_t id;
    Py_buffer data;

    // "I" = unsigned int (u32), "s*" = bytes-like object
    if (!PyArg_ParseTuple(args, "Is*", &id, &data)) {
        return NULL;
    }

    int32_t res = host_ore_stream_write(id, (const char*)data.buf, (uint32_t)data.len);
    PyBuffer_Release(&data);
    
    return PyLong_FromLong(res);
}

// _ore.stream_read(stream_id: int) -> bytes
static PyObject* py_ore_stream_read(PyObject* self, PyObject* args) {
    uint32_t id;

    if (!PyArg_ParseTuple(args, "I", &id)) {
        return NULL;
    }

    uint64_t packed = host_ore_stream_read(id);
    
    if (packed == 0) {
        // EOF or Empty
        return PyBytes_FromStringAndSize("", 0); 
    }

    uint32_t out_ptr = (uint32_t)(packed >> 32);
    uint32_t out_len = (uint32_t)(packed & 0xFFFFFFFFULL);
    char* raw_ptr = (char*)(uintptr_t)out_ptr;

    PyObject* py_bytes = PyBytes_FromStringAndSize(raw_ptr, (Py_ssize_t)out_len);
    
    // Always free the kernel-allocated buffer!
    ore_free(out_ptr, out_len);
    
    return py_bytes;
}

// _ore.stream_close(stream_id: int) -> int
static PyObject* py_ore_stream_close(PyObject* self, PyObject* args) {
    uint32_t id;

    if (!PyArg_ParseTuple(args, "I", &id)) {
        return NULL;
    }

    int32_t res = host_ore_stream_close(id);
    return PyLong_FromLong(res);
}

// Register Methods
static PyMethodDef OreMethods[] = {
    {"fetch", py_ore_fetch, METH_VARARGS, "Synchronous HTTP fetch via Ore Kernel"},
    {"fetch_async", py_ore_fetch_async, METH_VARARGS, "Asynchronous background HTTP fetch via Ore Kernel"},
    {"rpc_call", py_ore_rpc_call, METH_VARARGS, "Cross-sandbox binary memcpy RPC call via Ore Kernel"},
    {"rpc_spawn", py_ore_rpc_spawn, METH_VARARGS, "Spawns a persistent Stateful Actor in RAM"},
    {"rpc_close", py_ore_rpc_close, METH_VARARGS, "Closes a Stateful Actor and reclaims RAM"},
    {"rpc_parallel", py_ore_rpc_parallel, METH_VARARGS, "Multi-core parallel batch RPC fan-out"},
    {"stream_open", py_ore_stream_open, METH_VARARGS, "Opens a backpressured streaming connection"},
    {"stream_write", py_ore_stream_write, METH_VARARGS, "Writes binary data to a stream"},
    {"stream_read", py_ore_stream_read, METH_VARARGS, "Reads binary data from a stream"},
    {"stream_close", py_ore_stream_close, METH_VARARGS, "Closes a streaming connection"},
    {NULL, NULL, 0, NULL}
};

static struct PyModuleDef oremodule = {
    PyModuleDef_HEAD_INIT,
    "_ore", // Module name in Python: import _ore
    "Ore Kernel WASM Linker & RPC Bridge",
    -1,
    OreMethods
};

PyMODINIT_FUNC PyInit__ore(void) {
    return PyModule_Create(&oremodule);
}