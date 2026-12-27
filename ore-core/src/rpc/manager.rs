//! RpcManager: The In-Memory Process, Actor Mailbox, & Distributed Routing Hypervisor.
//!
//! - Manages Stateful Actors via bounded Tokio `mpsc` Mailboxes (`capacity: 1024`).
//! - Scales Stateless & Parallel RPC executions dynamically to `HostTelemetry.cpu_count`.
//! - Transparently routes local tool/Actor calls via RAM `memcpy` and remote `ore://` URIs
//!   over HTTP `POST /rpc` (enforcing the caller's Layer-7 egress firewall rules).

use super::lease::{CapabilityUri, LeaseManager};
use super::rate_limiter::{RpcRateLimitError, RpcRateLimiter};
use crate::sandbox::{ExecuteParams, WasmSandbox};
use dashmap::DashMap;
use ore_common::manifest::RpcLimits;
use ore_common::paths;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};

pub const ACTOR_MAILBOX_CAPACITY: usize = 1024;

struct ActorWorkItem {
    func_name: String,
    payload: Vec<u8>,
    reply_tx: oneshot::Sender<Result<Vec<u8>, String>>,
}

struct ActorHandle {
    pub tool_name: String,
    #[allow(dead_code)]
    pub owner_app: String,
    pub mailbox_tx: mpsc::Sender<ActorWorkItem>,
    pub in_flight: Arc<AtomicUsize>,
}

/// Guard ensuring `in_flight` is decremented even if an Actor request panics or drops early.
struct InFlightGuard(Arc<AtomicUsize>);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

/// Orchestrates Stateful Actor Mailboxes, Parallel Stateless Workers, Memory Leases, and Rate Limits.
pub struct RpcManager {
    pub leases: LeaseManager,
    pub rate_limiter: RpcRateLimiter,
    pub streams: crate::rpc::stream::StreamManager,
    actors: DashMap<String, ActorHandle>,
    active_processes: Arc<Mutex<HashMap<u32, String>>>,
}

impl Default for RpcManager {
    fn default() -> Self {
        Self::new()
    }
}

impl RpcManager {
    pub fn new() -> Self {
        Self {
            leases: LeaseManager::new(),
            rate_limiter: RpcRateLimiter::new(),
            actors: DashMap::new(),
            active_processes: Arc::new(Mutex::new(HashMap::new())),
            streams: crate::rpc::stream::StreamManager::new(),
        }
    }

    /// Syscall & HTTP Gate: Verifies that `app_id` is within its `[rpc_limits]` call
    /// and bandwidth quotas before allocating a single byte in the target sandbox.
    pub fn check_rate_limit(
        &self,
        app_id: &str,
        payload_bytes: usize,
        limits: &RpcLimits,
    ) -> Result<(), RpcRateLimitError> {
        let res = self
            .rate_limiter
            .check_and_consume(app_id, payload_bytes, limits);
        if let Err(ref err) = res {
            crate::kprintln!("-> [ORE-RPC RATE LIMITER] {}", err);
        }
        res
    }

    /// Spawns a persistent Stateful Actor (`Store` + `Instance`) wrapped in a dedicated
    /// bounded Mailbox worker (`capacity: 1024`). Returns its `CapabilityUri` (`ore://local/res/<uuid>`).
    pub fn spawn_actor(
        &self,
        sandbox: Arc<WasmSandbox>,
        caller_params: &ExecuteParams,
        target_tool: &str,
    ) -> Result<CapabilityUri, String> {
        let clean_tool = target_tool.trim().trim_end_matches(".wasm");
        if !caller_params.is_tool_allowed(clean_tool) {
            return Err(format!(
                "Permission Denied: Tool '{}' is not whitelisted in allowed_tools for '{}'.",
                clean_tool, caller_params.app_id
            ));
        }

        let wasm_path = paths::get_tools_dir().join(format!("{}.wasm", clean_tool));
        let wasm_binary = std::fs::read(&wasm_path)
            .map_err(|_| format!("Target tool '{}.wasm' not found in tools/", clean_tool))?;

        let mut actor_params = caller_params.clone();
        actor_params.tool_name = clean_tool.to_string();
        actor_params.wasm_path = wasm_path;
        actor_params.wasm_binary = wasm_binary;
        actor_params.args = vec![clean_tool.to_string()];

        let in_flight = Arc::new(AtomicUsize::new(0));
        let idle_ttl_secs = caller_params.rpc_limits.actor_idle_ttl_secs;
        let (resource_id, uri) = self.leases.register_actor(
            &caller_params.app_id,
            clean_tool,
            idle_ttl_secs,
            Arc::clone(&in_flight),
        );

        let (mailbox_tx, mut mailbox_rx) = mpsc::channel::<ActorWorkItem>(ACTOR_MAILBOX_CAPACITY);

        // Boot the instance synchronously on a worker thread to verify it initializes cleanly
        let (boot_tx, boot_rx) = oneshot::channel::<Result<(), String>>();
        let res_id_worker = resource_id.clone();
        let tool_worker = clean_tool.to_string();

        std::thread::spawn(move || {
            let mut live = match sandbox.boot_rpc_instance(&actor_params) {
                Ok(inst) => {
                    let _ = boot_tx.send(Ok(()));
                    inst
                }
                Err(e) => {
                    let _ = boot_tx.send(Err(format!(
                        "Failed to boot Stateful Actor '{}': {}",
                        tool_worker, e
                    )));
                    return;
                }
            };

            crate::kprintln!(
                "-> [ORE-RPC ACTOR] Stateful Actor '{}' (URI: ore://local/res/{}) booted and sleeping in RAM.",
                tool_worker,
                res_id_worker
            );

            // Sequential Actor Mailbox Loop: processes messages one-by-one against persistent RAM
            while let Some(work) = mailbox_rx.blocking_recv() {
                let res =
                    WasmSandbox::execute_rpc_on_instance(&mut live, &work.func_name, &work.payload)
                        .map_err(|e| e.to_string());

                // Touch-on-Call: refresh `last_active` on the lease
                sandbox.rpc_manager.leases.touch(&res_id_worker);
                let _ = work.reply_tx.send(res);
            }

            crate::kprintln!(
                "-> [ORE-RPC ACTOR] Stateful Actor '{}' (res/{}) mailbox closed. RAM reclaimed.",
                tool_worker,
                res_id_worker
            );
        });

        match boot_rx.blocking_recv() {
            Ok(Ok(())) => {
                self.actors.insert(
                    resource_id,
                    ActorHandle {
                        tool_name: clean_tool.to_string(),
                        owner_app: caller_params.app_id.clone(),
                        mailbox_tx,
                        in_flight,
                    },
                );
                Ok(uri)
            }
            Ok(Err(e)) => {
                self.leases.drop_lease(&resource_id);
                Err(e)
            }
            Err(_) => {
                self.leases.drop_lease(&resource_id);
                Err("Actor worker thread terminated unexpectedly during boot".to_string())
            }
        }
    }

    /// Sends an RPC call into a local Stateful Actor's bounded Mailbox and awaits the response.
    pub fn call_local_actor(
        &self,
        resource_id: &str,
        func_name: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, String> {
        let (mailbox_tx, in_flight, tool_name) = {
            let actor = self.actors.get(resource_id).ok_or_else(|| {
                format!(
                    "Stateful Actor 'ore://local/res/{}' not found or expired.",
                    resource_id
                )
            })?;
            (
                actor.mailbox_tx.clone(),
                Arc::clone(&actor.in_flight),
                actor.tool_name.clone(),
            )
        };

        // Mark in-flight BEFORE pushing to the mailbox so the Idle-TTL sweeper grants 100% immunity
        in_flight.fetch_add(1, Ordering::AcqRel);
        let _guard = InFlightGuard(in_flight);

        let (reply_tx, reply_rx) = oneshot::channel();
        let item = ActorWorkItem {
            func_name: func_name.to_string(),
            payload: payload.to_vec(),
            reply_tx,
        };

        mailbox_tx.blocking_send(item).map_err(|_| {
            format!(
                "Stateful Actor '{}' (res/{}) mailbox is closed.",
                tool_name, resource_id
            )
        })?;

        let result = reply_rx.blocking_recv().map_err(|_| {
            format!(
                "Stateful Actor '{}' (res/{}) worker failed while processing '{}'.",
                tool_name, resource_id, func_name
            )
        })?;

        self.leases.touch(resource_id);
        result
    }

    /// Fast-Path RAII Drop: closes a Stateful Actor's mailbox and drops its Wasmtime `Store` immediately.
    pub fn close_actor(&self, target: &str) -> bool {
        let res_id = if let Some(uri) = CapabilityUri::parse(target) {
            uri.resource_id
        } else {
            target.trim().to_string()
        };

        self.leases.drop_lease(&res_id);
        self.actors.remove(&res_id).is_some()
    }

    /// Slow-Path Idle-TTL Sweeper: called by the background GC loop in `ore-server`.
    /// Sweeps any Actor whose mailbox is empty (`in_flight == 0`) and whose idle time exceeds `actor_idle_ttl_secs`.
    pub fn sweep_idle_actors(&self) -> usize {
        let expired = self.leases.sweep_idle_actors();
        let mut count = 0;
        for res_id in expired {
            if self.actors.remove(&res_id).is_some() {
                count += 1;
            }
        }
        count
    }

    /// Transparent Local-or-Remote Router:
    /// - If `target` is a local `CapabilityUri` (`ore://local/res/<uuid>`) -> Actor Mailbox in RAM.
    /// - If `target` is a remote `CapabilityUri` (`ore://<host:port>/res/<uuid>`) or `http(s)://` -> HTTP `POST /rpc`.
    /// - Otherwise, `target` is a local tool name in `~/.ore/tools/{target}.wasm` -> Stateless `execute_rpc`.
    pub fn route_call(
        &self,
        sandbox: &Arc<WasmSandbox>,
        caller_params: &ExecuteParams,
        target: &str,
        func_name: &str,
        input_data: &[u8],
    ) -> Result<Vec<u8>, String> {
        // 1. Check if `target` is an `ore://` Capability URI
        if let Some(uri) = CapabilityUri::parse(target) {
            if uri.is_local() {
                self.log_rpc_execution(&caller_params.app_id, &uri.to_string(), func_name);
                return self.call_local_actor(&uri.resource_id, func_name, input_data);
            } else {
                return self.call_remote_node(
                    caller_params,
                    &format!("http://{}/rpc", uri.node_id),
                    None,
                    Some(&uri.to_string()),
                    func_name,
                    input_data,
                );
            }
        }

        // 2. Check if `target` is an explicit remote HTTP/HTTPS URL (e.g. "http://node2:6767/tool_name")
        if target.starts_with("http://") || target.starts_with("https://") {
            let parsed = reqwest::Url::parse(target)
                .map_err(|e| format!("Invalid remote RPC URL '{}': {}", target, e))?;
            let remote_tool = parsed
                .path_segments()
                .and_then(|mut s| s.next_back())
                .filter(|s| !s.is_empty() && *s != "rpc")
                .unwrap_or("default")
                .trim_end_matches(".wasm")
                .to_string();
            let endpoint = format!(
                "{}://{}{}/rpc",
                parsed.scheme(),
                parsed.host_str().unwrap_or("localhost"),
                parsed.port().map(|p| format!(":{}", p)).unwrap_or_default()
            );
            return self.call_remote_node(
                caller_params,
                &endpoint,
                Some(&remote_tool),
                None,
                func_name,
                input_data,
            );
        }

        // 3. Check if `target` is a raw UUID of an already-spawned local Actor
        if self.actors.contains_key(target.trim()) {
            return self.call_local_actor(target.trim(), func_name, input_data);
        }

        // 4. Local Stateless Tool in `~/.ore/tools/{target}.wasm`
        let clean_tool = target.trim().trim_end_matches(".wasm");
        if !caller_params.is_tool_allowed(clean_tool) {
            return Err(format!(
                "Permission Denied: Tool '{}' is not whitelisted in allowed_tools for '{}'.",
                clean_tool, caller_params.app_id
            ));
        }

        let wasm_path = paths::get_tools_dir().join(format!("{}.wasm", clean_tool));
        if !wasm_path.exists() {
            return Err(format!(
                "Target tool '{}.wasm' not found in tools/",
                clean_tool
            ));
        }
        let wasm_binary = std::fs::read(&wasm_path).map_err(|e| e.to_string())?;

        let mut child_params = caller_params.clone();
        child_params.tool_name = clean_tool.to_string();
        child_params.wasm_path = wasm_path;
        child_params.wasm_binary = wasm_binary;
        child_params.args = vec![clean_tool.to_string()];

        self.log_rpc_execution(&caller_params.app_id, clean_tool, func_name);
        sandbox
            .execute_rpc(child_params, func_name, input_data)
            .map_err(|e| e.to_string())
    }

    /// Multi-Core Parallel Fan-Out (`ore_rpc_parallel`):
    /// Fans out `payloads` across a worker pool dynamically bounded by
    /// `params.rpc_limits.resolve_max_concurrent(HostTelemetry.cpu_count)`.
    pub fn execute_parallel(
        &self,
        sandbox: &Arc<WasmSandbox>,
        caller_params: &ExecuteParams,
        target: &str,
        func_name: &str,
        payloads: Vec<Vec<u8>>,
    ) -> Result<Vec<Vec<u8>>, String> {
        if payloads.is_empty() {
            return Ok(Vec::new());
        }

        let host_cpus = crate::telemetry::get_host_telemetry().cpu_count.max(1);
        let max_workers = caller_params
            .rpc_limits
            .resolve_max_concurrent(host_cpus)
            .max(1);

        crate::kprintln!(
            "-> [ORE-RPC PARALLEL] Fanning out {} tasks to '{}' across {} parallel workers (CPU cores: {})...",
            payloads.len(),
            target,
            max_workers.min(payloads.len()),
            host_cpus
        );

        let mut results: Vec<Option<Vec<u8>>> = vec![None; payloads.len()];

        // Process in chunks of `max_workers` using scoped OS threads
        for (chunk_idx, chunk) in payloads.chunks(max_workers).enumerate() {
            let base_idx = chunk_idx * max_workers;
            let chunk_outcomes: Vec<Result<Vec<u8>, String>> = std::thread::scope(|s| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|payload| {
                        s.spawn(move || {
                            self.route_call(sandbox, caller_params, target, func_name, payload)
                        })
                    })
                    .collect();

                handles
                    .into_iter()
                    .map(|h| {
                        h.join()
                            .unwrap_or_else(|_| Err("Parallel RPC worker thread panicked".into()))
                    })
                    .collect()
            });

            for (offset, outcome) in chunk_outcomes.into_iter().enumerate() {
                results[base_idx + offset] = Some(outcome?);
            }
        }

        Ok(results.into_iter().map(|r| r.unwrap_or_default()).collect())
    }

    /// Opens a Full-Duplex Stream to a target tool.
    /// Enforces Path Traversal, Whitelists, and Rate Limiting centrally.
    pub fn open_stream(
        &self,
        sandbox: Arc<WasmSandbox>,
        caller_params: &ExecuteParams,
        target: &str,
    ) -> Result<u32, String> {
        let clean_tool = target.trim().trim_end_matches(".wasm");

        if !caller_params.is_tool_allowed(clean_tool) {
            return Err(format!(
                "Permission Denied: Tool '{}' is not whitelisted in allowed_tools for '{}'.",
                clean_tool, caller_params.app_id
            ));
        }

        let wasm_path = ore_common::paths::get_tools_dir().join(format!("{}.wasm", clean_tool));
        if !wasm_path.exists() {
            return Err(format!(
                "Target tool '{}.wasm' not found in tools/",
                clean_tool
            ));
        }

        let (id_a, id_b) = self.streams.create_pair();
        let target_tool = clean_tool.to_string();
        let mut child_params = caller_params.clone();
        child_params.tool_name = target_tool.clone();
        child_params.wasm_path = wasm_path;
        child_params.wasm_binary = std::fs::read(&child_params.wasm_path).unwrap_or_default();
        child_params.args = vec![target_tool];

        std::thread::spawn(move || {
            if let Ok(mut live) = sandbox.boot_rpc_instance(&child_params)
                && let Ok(handler) = live
                    .instance
                    .get_typed_func::<u32, ()>(&mut live.store, "ore_stream_handler")
            {
                let _ = handler.call(&mut live.store, id_b);
            }
            // Auto-close stream B when handler finishes
            sandbox.rpc_manager.streams.close(id_b);
        });

        Ok(id_a)
    }

    /// Routes an RPC call across the network via HTTP `POST /rpc`, enforcing the agent's
    /// `[network]` egress firewall rules (`check_egress`).
    fn call_remote_node(
        &self,
        caller_params: &ExecuteParams,
        endpoint_url: &str,
        tool_name: Option<&str>,
        resource_uri: Option<&str>,
        func_name: &str,
        input_data: &[u8],
    ) -> Result<Vec<u8>, String> {
        if !caller_params.network_enabled {
            return Err("Ore Firewall: Network access disabled for this agent".to_string());
        }

        let parsed_url = reqwest::Url::parse(endpoint_url)
            .map_err(|e| format!("Invalid remote RPC endpoint '{}': {}", endpoint_url, e))?;

        let rule = crate::sandbox::net::fetch::check_egress(
            "POST",
            &parsed_url,
            caller_params.allow_localhost_access,
            &caller_params.network_rules,
        )
        .map_err(|(_, msg)| msg)?;

        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .build()
            .map_err(|e| format!("Failed to build remote RPC HTTP client: {}", e))?;

        let mut req = client
            .post(parsed_url.clone())
            .header("X-App-ID", &caller_params.app_id)
            .header("X-Func-Name", func_name)
            .header("Content-Type", "application/octet-stream");

        if let Some(t) = tool_name {
            req = req.header("X-Tool-Name", t);
        }
        if let Some(uri) = resource_uri {
            req = req.header("X-Resource-URI", uri);
        }

        // Inject any host-side credentials bound to the matching `[[network.rules]]` entry
        for (h_name, template) in &rule.inject_headers {
            let rendered = ore_common::manifest::render_header_template(
                template,
                crate::sandbox::net::secrets::lookup,
            )
            .map_err(|e| format!("Ore Credentials error on remote RPC: {}", e))?;
            req = req.header(h_name, rendered);
        }

        let resp = req
            .body(input_data.to_vec())
            .send()
            .map_err(|e| format!("Remote RPC request to '{}' failed: {}", parsed_url, e))?;

        if !resp.status().is_success() {
            return Err(format!(
                "Remote RPC node '{}' returned HTTP {}",
                parsed_url,
                resp.status()
            ));
        }

        resp.bytes()
            .map(|b| b.to_vec())
            .map_err(|e| format!("Failed to read remote RPC response bytes: {}", e))
    }

    pub fn register_process(&self, pid: u32, tool_name: &str) {
        let mut lock = self.active_processes.lock().unwrap();
        lock.insert(pid, tool_name.to_string());
    }

    pub fn unregister_process(&self, pid: u32) {
        let mut lock = self.active_processes.lock().unwrap();
        lock.remove(&pid);
    }

    pub fn get_process(&self, pid: u32) -> Option<String> {
        let lock = self.active_processes.lock().unwrap();
        lock.get(&pid).cloned()
    }

    pub fn log_rpc_execution(&self, source_app: &str, target_tool: &str, func_name: &str) {
        crate::kprintln!(
            "-> [ORE-RPC] Memory Bridge Activated: '{}' invoked '{}' in '{}'",
            source_app,
            func_name,
            target_tool
        );
    }
}
