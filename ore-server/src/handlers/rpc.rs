//! API Gateway for Networked RPC & Stateful Actors (Planet-Scale Swarms)
//!
//! - `POST /rpc`: Executes a binary payload against either a Stateless Tool (`X-Tool-Name`)
//!   or a live Stateful Actor (`X-Resource-URI`), enforcing `[rpc_limits]` rate limiting.
//! - `POST /rpc/spawn`: Spawns a persistent Stateful Actor in RAM and returns its `CapabilityUri`.
//! - `DELETE /rpc/res/:id`: Fast-path RAII drop to immediately close a Stateful Actor and reclaim RAM.

use crate::state::KernelState;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use futures_util::{SinkExt, StreamExt};
use ore_common::paths;
use ore_core::sandbox::ExecuteParams;
use std::sync::Arc;

fn build_caller_params(
    manifest: &ore_common::manifest::AppManifest,
    tool_name: &str,
) -> ExecuteParams {
    let wasm_path = paths::get_tools_dir().join(format!("{}.wasm", tool_name));
    let wasm_binary = std::fs::read(&wasm_path).unwrap_or_default();

    ExecuteParams {
        tool_name: tool_name.to_string(),
        wasm_binary,
        fuel_limit: manifest.execution.max_cpu_instructions,
        args: vec![tool_name.to_string()],
        stdin: None,
        inception: None,
        allowed_read_paths: manifest.file_system.allowed_read_paths.clone(),
        allowed_write_paths: manifest.file_system.allowed_write_paths.clone(),
        network_enabled: manifest.network.network_enabled,
        allow_localhost_access: manifest.network.allow_localhost_access,
        network_rules: manifest.network.rules.clone(),
        dynamic_vfs_path: None,
        wasm_path,
        app_id: manifest.app_id.clone(),
        allowed_tools: manifest.execution.allowed_tools.clone(),
        rpc_limits: manifest.rpc_limits.clone(),
    }
}

/// `POST /rpc` — Binary RPC Execution (Stateless Tool or Stateful Actor URI)
pub async fn network_rpc(
    State(state): State<Arc<KernelState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let app_id = headers
        .get("X-App-ID")
        .and_then(|h| h.to_str().ok())
        .ok_or(StatusCode::BAD_REQUEST)?;

    let func_name = headers
        .get("X-Func-Name")
        .and_then(|h| h.to_str().ok())
        .ok_or(StatusCode::BAD_REQUEST)?;

    // Target can be a Stateful Actor URI (`X-Resource-URI`) or a Tool Name (`X-Tool-Name`)
    let target = headers
        .get("X-Resource-URI")
        .or_else(|| headers.get("X-Tool-Name"))
        .and_then(|h| h.to_str().ok())
        .ok_or(StatusCode::BAD_REQUEST)?;

    let manifest = state
        .registry
        .get_app(app_id)
        .ok_or(StatusCode::UNAUTHORIZED)?
        .clone();

    if !manifest.execution.can_execute_wasm {
        return Err(StatusCode::FORBIDDEN);
    }

    // BORDER TOLL: Enforce `[rpc_limits]` Token-Bucket Rate Limiter before allocating RAM
    if state
        .sandbox
        .rpc_manager
        .check_rate_limit(app_id, body.len(), &manifest.rpc_limits)
        .is_err()
    {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }

    // If targeting a named tool directly, verify manifest permission up front
    if !target.starts_with("ore://") && !manifest.execution.allowed_tools.contains(&"*".to_string())
    {
        let clean = target.trim().trim_end_matches(".wasm");
        if !manifest
            .execution
            .allowed_tools
            .iter()
            .any(|t| t.trim().trim_end_matches(".wasm") == clean)
        {
            ore_core::kprintln!(
                "-> [NETWORK RPC ERROR] Tool '{}' is not whitelisted for Agent '{}'",
                target,
                app_id
            );
            return Err(StatusCode::FORBIDDEN);
        }
    }

    let params = build_caller_params(&manifest, target.trim_end_matches(".wasm"));
    let target_str = target.to_string();
    let func_name_str = func_name.to_string();
    let body_vec = body.to_vec();
    let sandbox = Arc::clone(&state.sandbox);

    let result = tokio::task::spawn_blocking(move || {
        sandbox
            .rpc_manager
            .route_call(&sandbox, &params, &target_str, &func_name_str, &body_vec)
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    match result {
        Ok(output_data) => {
            ore_core::kprintln!("-> [NETWORK RPC SUCCESS] Delivered binary payload response.");
            Ok(Response::builder()
                .status(StatusCode::OK)
                .header("Content-Type", "application/octet-stream")
                .body(axum::body::Body::from(output_data))
                .unwrap())
        }
        Err(e) => {
            ore_core::kprintln!("-> [NETWORK RPC ERROR] {}", e);
            if e.contains("not found") {
                Err(StatusCode::NOT_FOUND)
            } else if e.contains("Permission Denied") {
                Err(StatusCode::FORBIDDEN)
            } else {
                Err(StatusCode::INTERNAL_SERVER_ERROR)
            }
        }
    }
}

/// `POST /rpc/spawn` — Spawns a persistent Stateful Actor in RAM and returns its `CapabilityUri`
pub async fn spawn_actor_handler(
    State(state): State<Arc<KernelState>>,
    headers: HeaderMap,
) -> Result<String, StatusCode> {
    let app_id = headers
        .get("X-App-ID")
        .and_then(|h| h.to_str().ok())
        .ok_or(StatusCode::BAD_REQUEST)?;
    let tool_name = headers
        .get("X-Tool-Name")
        .and_then(|h| h.to_str().ok())
        .ok_or(StatusCode::BAD_REQUEST)?;

    let manifest = state
        .registry
        .get_app(app_id)
        .ok_or(StatusCode::UNAUTHORIZED)?
        .clone();

    if !manifest.execution.can_execute_wasm {
        return Err(StatusCode::FORBIDDEN);
    }

    if state
        .sandbox
        .rpc_manager
        .check_rate_limit(app_id, 0, &manifest.rpc_limits)
        .is_err()
    {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }

    let params = build_caller_params(&manifest, tool_name.trim_end_matches(".wasm"));
    let tool_str = tool_name.to_string();
    let sandbox = Arc::clone(&state.sandbox);

    let result = tokio::task::spawn_blocking(move || {
        sandbox
            .rpc_manager
            .spawn_actor(Arc::clone(&sandbox), &params, &tool_str)
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    match result {
        Ok(uri) => Ok(uri.to_string()),
        Err(e) => {
            ore_core::kprintln!("-> [NETWORK RPC SPAWN ERROR] {}", e);
            if e.contains("Permission Denied") {
                Err(StatusCode::FORBIDDEN)
            } else if e.contains("not found") {
                Err(StatusCode::NOT_FOUND)
            } else {
                Err(StatusCode::INTERNAL_SERVER_ERROR)
            }
        }
    }
}

/// `GET /rpc/ws/:tool_name` - Serverless WebSocket API Gateway.
/// Frontend clients connect here. Ore boots the `.wasm` tool, streams WS messages into WASM RAM,
/// and streams WASM output back to the client in real-time.
pub async fn websocket_stream_handler(
    ws: WebSocketUpgrade,
    Path(tool_name): Path<String>,
    State(state): State<Arc<KernelState>>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    // Resolve the calling application
    let app_id = headers
        .get("X-App-ID")
        .and_then(|h| h.to_str().ok())
        .ok_or(StatusCode::BAD_REQUEST)?;

    let manifest = state
        .registry
        .get_app(app_id)
        .ok_or(StatusCode::UNAUTHORIZED)?
        .clone();

    if !manifest.execution.can_execute_wasm {
        return Err(StatusCode::FORBIDDEN);
    }

    // Verify tool permission
    let clean_tool = tool_name.trim_end_matches(".wasm");

    if !manifest.execution.allowed_tools.contains(&"*".to_string())
        && !manifest
            .execution
            .allowed_tools
            .iter()
            .any(|t| t.trim().trim_end_matches(".wasm") == clean_tool)
    {
        return Err(StatusCode::FORBIDDEN);
    }

    // Rate limit
    if state
        .sandbox
        .rpc_manager
        .check_rate_limit(app_id, 0, &manifest.rpc_limits)
        .is_err()
    {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }

    // Reuse the existing parameter builder
    let params = build_caller_params(&manifest, clean_tool);

    let (id_external, id_sandbox) = state.sandbox.rpc_manager.streams.create_pair();

    let sandbox = Arc::clone(&state.sandbox);
    let manager_clone = Arc::clone(&state.sandbox.rpc_manager);

    // Boot the Sandbox in a background thread
    std::thread::spawn(move || {
        if let Ok(mut live) = sandbox.boot_rpc_instance(&params)
            && let Ok(handler) = live
                .instance
                .get_typed_func::<u32, ()>(&mut live.store, "ore_stream_handler")
        {
            let _ = handler.call(&mut live.store, id_sandbox);
        }
        sandbox.rpc_manager.streams.close(id_sandbox);
    });

    // Upgrade the HTTP request to a WebSocket and bridge it to Tokio `mpsc`
    Ok(ws.on_upgrade(move |socket| async move {
        let (mut ws_tx, mut ws_rx) = socket.split();

        // Read from WebSocket -> Write to Ore Sandbox
        let m1 = manager_clone.clone();
        let t1 = tokio::spawn(async move {
            while let Some(Ok(msg)) = ws_rx.next().await {
                let data = match msg {
                    Message::Binary(b) => b,
                    Message::Text(t) => t.into_bytes(),
                    _ => continue,
                };
                if m1.streams.write(id_external, data).is_err() {
                    break; // Sandbox closed
                }
            }
        });

        // Read from Ore Sandbox -> Write to WebSocket
        let m2 = manager_clone.clone();
        let t2 = tokio::spawn(async move {
            loop {
                // Read from kernel stream (blocking OS thread, so wrap in spawn_blocking)
                let m2_clone = m2.clone();
                let data =
                    match tokio::task::spawn_blocking(move || m2_clone.streams.read(id_external))
                        .await
                    {
                        Ok(Ok(d)) if !d.is_empty() => d,
                        _ => break, // EOF or Error
                    };
                if ws_tx.send(Message::Binary(data)).await.is_err() {
                    break; // Client disconnected
                }
            }
        });

        let _ = tokio::join!(t1, t2);
        manager_clone.streams.close(id_external);
    }))
}

/// `DELETE /rpc/res/:id` — Fast-Path RAII Drop for a Stateful Actor
pub async fn drop_actor_handler(
    State(state): State<Arc<KernelState>>,
    Path(res_id): Path<String>,
) -> Result<String, StatusCode> {
    if state.sandbox.rpc_manager.close_actor(&res_id) {
        Ok(format!(
            "SUCCESS: Stateful Actor '{}' closed and RAM reclaimed.",
            res_id
        ))
    } else {
        Err(StatusCode::NOT_FOUND)
    }
}
