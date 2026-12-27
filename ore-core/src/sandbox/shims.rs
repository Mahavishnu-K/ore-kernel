use super::net::execute_ore_fetch;
use super::params::ExecuteParams;
use super::state::OreSandboxState;
use crate::linker::HasLinkerState;
use crate::rpc::stream::MAX_STREAM_CHUNK_BYTES;
use anyhow::Result;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use wasmtime::{AsContext, Caller, Extern, Linker, Memory, Store, Table, TableType};

fn read_mem_bytes(mem: &Memory, caller: &impl AsContext, ptr: u32, len: u32) -> Option<Vec<u8>> {
    if len == 0 {
        return Some(vec![]);
    }
    let data = mem.data(caller);
    let start = ptr as usize;
    let end = start.checked_add(len as usize)?;
    if end > data.len() {
        return None;
    }
    Some(data[start..end].to_vec())
}

fn read_mem_string(mem: &Memory, caller: &impl AsContext, ptr: u32, len: u32) -> Option<String> {
    let bytes = read_mem_bytes(mem, caller, ptr, len)?;
    String::from_utf8(bytes).ok()
}

fn parse_headers_json(headers_str: Option<&str>) -> Result<Option<HashMap<String, String>>, i32> {
    match headers_str {
        Some(s) if !s.trim().is_empty() => {
            match serde_json::from_str::<HashMap<String, String>>(s) {
                Ok(h) => Ok(Some(h)),
                Err(e) => {
                    crate::kprintln!("-> [SANDBOX WARN] Malformed headers JSON: {}", e);
                    Err(-1)
                }
            }
        }
        _ => Ok(None),
    }
}

/// Injects the 4 ORE-RPC host syscalls (`ore_rpc_call`, `ore_rpc_spawn`, `ore_rpc_close`, `ore_rpc_parallel`) into the Linker.
pub fn register_ore_rpc(linker: &mut Linker<OreSandboxState>) -> Result<()> {
    //ore_rpc_call(target_ptr, target_len, func_ptr, func_len, data_ptr, data_len) -> u64
    linker.func_wrap(
        "env",
        "ore_rpc_call",
        |mut caller: Caller<'_, OreSandboxState>,
         target_ptr: u32,
         target_len: u32,
         func_ptr: u32,
         func_len: u32,
         data_ptr: u32,
         data_len: u32|
         -> u64 {
            let memory = match caller.get_export("memory") {
                Some(Extern::Memory(mem)) => mem,
                _ => return 0,
            };

            let target = match read_mem_string(&memory, &caller, target_ptr, target_len) {
                Some(s) => s,
                None => return 0,
            };

            let func_name = match read_mem_string(&memory, &caller, func_ptr, func_len) {
                Some(s) => s,
                None => return 0,
            };

            let input_data = match read_mem_bytes(&memory, &caller, data_ptr, data_len) {
                Some(b) => b,
                None => return 0,
            };

            let params = Arc::clone(&caller.data().params);
            let engine = Arc::clone(&caller.data().sandbox);

            // This charges exactly 1 call and `input_data.len()` bytes against the [rpc_limits].
            if engine
                .rpc_manager
                .check_rate_limit(&params.app_id, input_data.len(), &params.rpc_limits)
                .is_err()
            {
                // The rate limiter already logs the warning. We return 0 (NULL) to the guest.
                return 0;
            }

            let result_data = match engine.rpc_manager.route_call(
                &engine,
                &params,
                &target,
                &func_name,
                &input_data,
            ) {
                Ok(data) => data,
                Err(e) => {
                    crate::kprintln!("-> [ORE-RPC ERROR] {}", e);
                    return 0;
                }
            };

            write_bytes_to_caller(&mut caller, &memory, &result_data)
        },
    )?;

    // ore_rpc_spawn(tool_ptr, tool_len) -> u64 (packed ptr/len of "ore://local/res/<uuid>")
    linker.func_wrap(
        "env",
        "ore_rpc_spawn",
        |mut caller: Caller<'_, OreSandboxState>, tool_ptr: u32, tool_len: u32| -> u64 {
            let memory = match caller.get_export("memory") {
                Some(Extern::Memory(mem)) => mem,
                _ => return 0,
            };

            let tool_name = match read_mem_string(&memory, &caller, tool_ptr, tool_len) {
                Some(s) => s,
                None => return 0,
            };

            let params = Arc::clone(&caller.data().params);
            let engine = Arc::clone(&caller.data().sandbox);

            if engine
                .rpc_manager
                .check_rate_limit(&params.app_id, 0, &params.rpc_limits)
                .is_err()
            {
                return 0;
            }

            let uri = match engine
                .rpc_manager
                .spawn_actor(Arc::clone(&engine), &params, &tool_name)
            {
                Ok(u) => u.to_string(),
                Err(e) => {
                    crate::kprintln!("-> [ORE-RPC SPAWN ERROR] {}", e);
                    return 0;
                }
            };

            write_bytes_to_caller(&mut caller, &memory, uri.as_bytes())
        },
    )?;

    // ore_rpc_close(uri_ptr, uri_len) -> i32 (0 = closed, -1 = not found)
    linker.func_wrap(
        "env",
        "ore_rpc_close",
        |mut caller: Caller<'_, OreSandboxState>, uri_ptr: u32, uri_len: u32| -> i32 {
            let memory = match caller.get_export("memory") {
                Some(Extern::Memory(mem)) => mem,
                _ => return -1,
            };

            let uri_str = match read_mem_string(&memory, &caller, uri_ptr, uri_len) {
                Some(s) => s,
                None => return -1,
            };

            let engine = Arc::clone(&caller.data().sandbox);
            if engine.rpc_manager.close_actor(&uri_str) {
                0
            } else {
                -1
            }
        },
    )?;

    // ore_rpc_parallel(target_ptr, target_len, func_ptr, func_len, batch_ptr, batch_len) -> u64
    linker.func_wrap(
        "env",
        "ore_rpc_parallel",
        |mut caller: Caller<'_, OreSandboxState>,
         target_ptr: u32,
         target_len: u32,
         func_ptr: u32,
         func_len: u32,
         batch_ptr: u32,
         batch_len: u32|
         -> u64 {
            let memory = match caller.get_export("memory") {
                Some(Extern::Memory(mem)) => mem,
                _ => return 0,
            };

            let target = match read_mem_string(&memory, &caller, target_ptr, target_len) {
                Some(s) => s,
                None => return 0,
            };

            let func_name = match read_mem_string(&memory, &caller, func_ptr, func_len) {
                Some(s) => s,
                None => return 0,
            };

            let batch_bytes = match read_mem_bytes(&memory, &caller, batch_ptr, batch_len) {
                Some(b) => b,
                None => return 0,
            };

            let payloads = match crate::rpc::RpcMemcpy::unpack_batch(&batch_bytes) {
                Ok(p) => p,
                Err(e) => {
                    crate::kprintln!("-> [ORE-RPC PARALLEL ERROR] {}", e);
                    return 0;
                }
            };

            let params = Arc::clone(&caller.data().params);
            let engine = Arc::clone(&caller.data().sandbox);

            // Charge rate limiter for each item in the parallel batch
            for item in &payloads {
                if engine
                    .rpc_manager
                    .check_rate_limit(&params.app_id, item.len(), &params.rpc_limits)
                    .is_err()
                {
                    return 0;
                }
            }

            let outputs = match engine
                .rpc_manager
                .execute_parallel(&engine, &params, &target, &func_name, payloads)
            {
                Ok(out) => out,
                Err(e) => {
                    crate::kprintln!("-> [ORE-RPC PARALLEL ERROR] {}", e);
                    return 0;
                }
            };

            let packed_out = crate::rpc::RpcMemcpy::pack_batch(&outputs);
            write_bytes_to_caller(&mut caller, &memory, &packed_out)
        },
    )?;

    Ok(())
}

/// Allocates a buffer of `data.len()` inside the calling Sandbox A via its `ore_alloc` export,
/// writes `data` into Sandbox A's linear memory, and returns the packed `(ptr << 32) | len`.
fn write_bytes_to_caller(
    caller: &mut Caller<'_, OreSandboxState>,
    memory: &Memory,
    data: &[u8],
) -> u64 {
    if data.is_empty() {
        return 0;
    }

    let alloc_func = match caller.get_export("ore_alloc") {
        Some(Extern::Func(f)) => f,
        _ => {
            crate::kprintln!(
                "-> [ORE-RPC FATAL] Host agent lacks ore_alloc() export. Cannot return RPC payload."
            );
            return 0;
        }
    };

    let alloc_typed = match alloc_func.typed::<u32, u32>(&*caller) {
        Ok(f) => f,
        Err(_) => return 0,
    };

    let out_ptr = match alloc_typed.call(&mut *caller, data.len() as u32) {
        Ok(ptr) => ptr,
        Err(_) => return 0,
    };

    if memory.write(&mut *caller, out_ptr as usize, data).is_err() {
        return 0;
    }

    // Pack pointer (high 32) and length (low 32)
    ((out_ptr as u64) << 32) | (data.len() as u64)
}

pub fn register_ore_stream(linker: &mut Linker<OreSandboxState>) -> Result<()> {
    // ore_stream_open(target_ptr, target_len) -> i32 (Stream ID)
    linker.func_wrap(
        "env",
        "ore_stream_open",
        |mut caller: Caller<'_, OreSandboxState>, target_ptr: u32, target_len: u32| -> i32 {
            let memory = match caller.get_export("memory") {
                Some(Extern::Memory(mem)) => mem,
                _ => return -1,
            };
            let target = match read_mem_string(&memory, &caller, target_ptr, target_len) {
                Some(s) => s,
                None => return -1,
            };

            let engine = Arc::clone(&caller.data().sandbox);
            let params = Arc::clone(&caller.data().params);

            // Rate limit check
            if engine
                .rpc_manager
                .check_rate_limit(&params.app_id, 0, &params.rpc_limits)
                .is_err()
            {
                return -7;
            }

            let (id_a, id_b) = engine.rpc_manager.streams.create_pair();
            let target_tool = target.trim().trim_end_matches(".wasm").to_string();

            // Spawn Sandbox B in the background and pass it `id_b`
            std::thread::spawn(move || {
                let mut child_params = (*params).clone();
                child_params.tool_name = target_tool.clone();
                child_params.wasm_path =
                    ore_common::paths::get_tools_dir().join(format!("{}.wasm", target_tool));
                child_params.wasm_binary =
                    std::fs::read(&child_params.wasm_path).unwrap_or_default();

                if let Ok(mut live) = engine.boot_rpc_instance(&child_params)
                    && let Ok(handler) = live
                        .instance
                        .get_typed_func::<u32, ()>(&mut live.store, "ore_stream_handler")
                {
                    let _ = handler.call(&mut live.store, id_b);
                }
                // Auto-close stream B when handler finishes
                engine.rpc_manager.streams.close(id_b);
            });

            id_a as i32
        },
    )?;

    // ore_stream_write(stream_id, data_ptr, data_len) -> i32
    linker.func_wrap(
        "env",
        "ore_stream_write",
        |mut caller: Caller<'_, OreSandboxState>,
         stream_id: u32,
         data_ptr: u32,
         data_len: u32|
         -> i32 {
            let memory = match caller.get_export("memory") {
                Some(Extern::Memory(mem)) => mem,
                _ => return -1,
            };

            let data = match read_mem_bytes(&memory, &caller, data_ptr, data_len) {
                Some(b) => b,
                None => return -1,
            };

            let engine = Arc::clone(&caller.data().sandbox);

            // --- THE CHUNKING ENGINE ---
            // We slice large payloads into 1MB chunks to enforce physical RAM limits.
            let mut total_written = 0;

            for chunk in data.chunks(MAX_STREAM_CHUNK_BYTES) {
                match engine.rpc_manager.streams.write(stream_id, chunk.to_vec()) {
                    Ok(len) => {
                        total_written += len;
                    }
                    Err(_) => {
                        // Stream was closed by the receiver mid-transfer!
                        if total_written == 0 {
                            return -1;
                        } else {
                            break;
                        }
                    }
                }
            }

            total_written as i32
        },
    )?;

    // ore_stream_read(stream_id) -> u64 (Packed Ptr/Len)
    linker.func_wrap(
        "env",
        "ore_stream_read",
        |mut caller: Caller<'_, OreSandboxState>, stream_id: u32| -> u64 {
            let memory = match caller.get_export("memory") {
                Some(Extern::Memory(mem)) => mem,
                _ => return 0,
            };
            let engine = Arc::clone(&caller.data().sandbox);

            let data = match engine.rpc_manager.streams.read(stream_id) {
                Ok(d) if !d.is_empty() => d,
                _ => return 0, // EOF or Error
            };

            write_bytes_to_caller(&mut caller, &memory, &data)
        },
    )?;

    // ore_stream_close(stream_id) -> i32
    linker.func_wrap(
        "env",
        "ore_stream_close",
        |caller: Caller<'_, OreSandboxState>, stream_id: u32| -> i32 {
            let engine = Arc::clone(&caller.data().sandbox);
            engine.rpc_manager.streams.close(stream_id);
            0
        },
    )?;

    Ok(())
}

/// Injects the `ore::fetch` host syscall into the Linker
pub fn register_ore_fetch(
    linker: &mut Linker<OreSandboxState>,
    host_tmp_dir: &Path,
    params: &ExecuteParams,
) -> Result<()> {
    let network_enabled = params.network_enabled;
    let localhost_access = params.allow_localhost_access;
    let rules = params.network_rules.clone();
    let tmp_dir = host_tmp_dir.to_path_buf();

    // sync fetch closure for move into linker
    let rules_sync = rules.clone();
    let tmp_dir_sync = tmp_dir.clone();

    // Register the synchronous fetch function
    linker.func_wrap(
        "ore",
        "fetch",
        move |mut caller: Caller<'_, OreSandboxState>,
              method_ptr: u32,
              method_len: u32,
              url_ptr: u32,
              url_len: u32,
              headers_ptr: u32,
              headers_len: u32,
              body_ptr: u32,
              body_len: u32,
              filename_ptr: u32,
              filename_len: u32|
              -> i32 {
            let memory = match caller.get_export("memory") {
                Some(Extern::Memory(mem)) => mem,
                _ => {
                    crate::kprintln!(
                        "-> [SANDBOX ERROR] Failed to find 'memory' export. Invalid WASM."
                    );
                    return -1;
                }
            };

            let method = match read_mem_string(&memory, &caller, method_ptr, method_len) {
                Some(m) => m.to_uppercase(),
                None => return -1,
            };

            let url = match read_mem_string(&memory, &caller, url_ptr, url_len) {
                Some(u) => u,
                None => return -1,
            };

            let filename = match read_mem_string(&memory, &caller, filename_ptr, filename_len) {
                Some(f) => f,
                None => return -1,
            };

            let body = read_mem_bytes(&memory, &caller, body_ptr, body_len).unwrap_or_default();

            let parsed_url = match reqwest::Url::parse(&url) {
                Ok(u) => u,
                Err(e) => {
                    crate::kprintln!(
                        "-> [SANDBOX BLOCKED] Invalid URL format provided by Agent: {}",
                        e
                    );
                    return -1;
                }
            };

            // Parse headers safely: if len == 0, it's None. If len > 0, validate JSON.
            let headers: Option<HashMap<String, String>> = if headers_len > 0 {
                let headers_str = match read_mem_string(&memory, &caller, headers_ptr, headers_len)
                {
                    Some(s) => s,
                    None => return -1,
                };
                match parse_headers_json(Some(&headers_str)) {
                    Ok(h) => h,
                    Err(code) => return code,
                }
            } else {
                None
            };

            let meta_dest = tmp_dir_sync.join(format!("{}.meta", filename));

            let host_only = parsed_url.host_str().unwrap_or("");
            crate::kprintln!(
                "-> [SANDBOX SYNC INTERCEPT] Guest requested {} to {}",
                method,
                host_only
            );

            if filename.contains('/') || filename.contains('\\') || filename.contains("..") {
                crate::kprintln!("-> [SANDBOX ERROR] Path traversal blocked: {}", filename);
                return -1;
            }

            let fetch_res = execute_ore_fetch(
                &method,
                &parsed_url,
                headers.as_ref(),
                &body,
                &filename,
                network_enabled,
                localhost_access,
                &rules_sync,
                &tmp_dir_sync,
                |meta| {
                    if let Ok(meta_json) = serde_json::to_string(meta) {
                        let _ = std::fs::write(&meta_dest, meta_json);
                    }
                },
            );

            match fetch_res {
                Ok(meta) => meta.status as i32,
                Err((code, _)) => code,
            }
        },
    )?;

    // Register the asynchronous fetch function
    linker.func_wrap(
        "ore",
        "fetch_async",
        move |mut caller: Caller<'_, OreSandboxState>,
              method_ptr: u32,
              method_len: u32,
              url_ptr: u32,
              url_len: u32,
              headers_ptr: u32,
              headers_len: u32,
              body_ptr: u32,
              body_len: u32,
              filename_ptr: u32,
              filename_len: u32|
              -> i32 {
            let memory = match caller.get_export("memory") {
                Some(Extern::Memory(mem)) => mem,
                _ => {
                    crate::kprintln!(
                        "-> [SANDBOX ERROR] Failed to find 'memory' export. Invalid WASM."
                    );
                    return -1;
                }
            };

            let method = match read_mem_string(&memory, &caller, method_ptr, method_len) {
                Some(m) => m.to_uppercase(),
                None => return -1,
            };

            let url = match read_mem_string(&memory, &caller, url_ptr, url_len) {
                Some(u) => u,
                None => return -1,
            };

            let filename = match read_mem_string(&memory, &caller, filename_ptr, filename_len) {
                Some(f) => f,
                None => return -1,
            };

            let body = read_mem_bytes(&memory, &caller, body_ptr, body_len).unwrap_or_default();

            let parsed_url = match reqwest::Url::parse(&url) {
                Ok(u) => u,
                Err(e) => {
                    crate::kprintln!(
                        "-> [SANDBOX BLOCKED] Invalid URL format provided by Agent: {}",
                        e
                    );
                    return -1;
                }
            };

            // Parse headers safely: if len == 0, it's None. If len > 0, validate JSON.
            let headers: Option<HashMap<String, String>> = if headers_len > 0 {
                let headers_str = match read_mem_string(&memory, &caller, headers_ptr, headers_len)
                {
                    Some(s) => s,
                    None => return -1,
                };
                match parse_headers_json(Some(&headers_str)) {
                    Ok(h) => h,
                    Err(code) => return code,
                }
            } else {
                None
            };

            if !network_enabled {
                crate::kprintln!("-> [FIREWALL] Network access globally disabled.");
                return -1;
            }

            let host_only = parsed_url.host_str().unwrap_or("");
            crate::kprintln!(
                "-> [SANDBOX ASYNC INTERCEPT] Guest requested {} to {}",
                method,
                host_only
            );

            if filename.contains('/') || filename.contains('\\') || filename.contains("..") {
                crate::kprintln!("-> [SANDBOX ERROR] Path traversal blocked: {}", filename);
                return -1;
            }

            if let Err((code, msg)) = crate::sandbox::net::fetch::preflight(
                &method,
                &parsed_url,
                localhost_access,
                &rules,
            ) {
                crate::kprintln!("-> [FIREWALL] {}", msg);
                return code;
            }

            // spwan a thread to handle the async fetch
            let rules_clone = rules.clone();
            let tmp_dir_clone = tmp_dir.clone();
            let filename_clone = filename.clone();
            let method_clone = method.clone();
            let parsed_url_clone = parsed_url.clone();
            let body_clone = body.clone();
            let headers_clone = headers.clone();

            crate::kprintln!(
                "-> [SANDBOX ASYNC FETCH QUEUED] {} {}",
                method,
                parsed_url.host_str().unwrap_or("")
            );

            std::thread::spawn(move || {
                let meta_dest = tmp_dir_clone.join(format!("{}.meta", filename_clone));
                let done_dest = tmp_dir_clone.join(format!("{}.done", filename_clone));

                let fetch_res = execute_ore_fetch(
                    &method_clone,
                    &parsed_url_clone,
                    headers_clone.as_ref(),
                    &body_clone,
                    &filename_clone,
                    network_enabled,
                    localhost_access,
                    &rules_clone,
                    &tmp_dir_clone,
                    |meta| {
                        // Writes metadata immediately upon receiving headers (unblocks live stream)
                        if let Ok(meta_json) = serde_json::to_string(meta) {
                            let tmp_meta = meta_dest.with_extension("tmp");
                            let _ = std::fs::write(&tmp_meta, meta_json);
                            let _ = std::fs::rename(&tmp_meta, &meta_dest);
                        }
                    },
                );

                // If upstream request fails entirely before writing body, write sentinel error into .done
                if let Err((code, err_msg)) = fetch_res {
                    let _ =
                        std::fs::write(&done_dest, format!("error:{} (code {})", err_msg, code));
                    let err_meta = serde_json::json!({
                        "status": 502,
                        "status_text": err_msg,
                        "headers": {},
                        "cookies": {}
                    });
                    let _ = std::fs::write(&meta_dest, err_meta.to_string());
                }
            });

            0
        },
    )?;

    Ok(())
}

/// Sets up the indirect OS table for dynamic linking
pub fn create_os_routing_table(
    linker: &mut Linker<OreSandboxState>,
    store: &mut Store<OreSandboxState>,
) -> Result<()> {
    let table_type: TableType = TableType::new(wasmtime::RefType::FUNCREF, 1024, Some(65536));
    let os_table = Table::new(&mut *store, table_type, wasmtime::Ref::Func(None))
        .expect("FATAL: Failed to create OS Routing Table");

    store.data_mut().linker_state_mut().os_table = Some(os_table);

    linker
        .define(&mut *store, "env", "__indirect_function_table", os_table)
        .expect("FATAL: Failed to inject OS Table");

    Ok(())
}
