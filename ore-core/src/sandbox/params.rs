use crate::registry::NetworkRule;
use ore_common::manifest::RpcLimits;
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone)] // MUST derive Clone so child RPC processes can inherit the parent's permissions
pub struct ExecuteParams {
    pub tool_name: String,
    pub wasm_binary: Vec<u8>,
    pub fuel_limit: u64,
    pub args: Vec<String>,
    pub stdin: Option<Vec<u8>>,
    pub inception: Option<(String, String)>,
    pub allowed_read_paths: Vec<String>,
    pub allowed_write_paths: Vec<String>,
    pub network_enabled: bool,
    pub allow_localhost_access: bool,
    pub network_rules: Vec<NetworkRule>,
    pub dynamic_vfs_path: Option<String>,
    pub wasm_path: PathBuf,
    pub app_id: String, // Tracks the executing agent's identity
    pub allowed_tools: Vec<String>,
    pub rpc_limits: RpcLimits,
}

impl ExecuteParams {
    /// Verifies that `target_tool` is free of path traversal characters and is whitelisted
    /// in the agent's `allowed_tools` manifest (`"*"` allows any tool in `~/.ore/tools/`).
    pub fn is_tool_allowed(&self, target_tool: &str) -> bool {
        let clean = target_tool.trim().trim_end_matches(".wasm");
        if clean.is_empty() || clean.contains("..") || clean.contains('/') || clean.contains('\\') {
            return false;
        }
        self.allowed_tools.iter().any(|t| {
            let t_clean = t.trim().trim_end_matches(".wasm");
            t_clean == "*" || t_clean == clean
        })
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OreResponseMeta {
    pub status: u16,
    pub status_text: String,
    pub headers: HashMap<String, String>,
    pub cookies: HashMap<String, String>,
}
