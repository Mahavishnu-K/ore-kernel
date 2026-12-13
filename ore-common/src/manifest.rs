//! Agent Manifest specification, permission models, and validation logic.

use crate::constants::{
    DEFAULT_ACTOR_IDLE_TTL_SECS, DEFAULT_FUEL_LIMIT, DEFAULT_MAX_CONCURRENT_PROCESSES,
    DEFAULT_MAX_JSON_TOKENS, DEFAULT_MAX_KV_CACHE_MB, DEFAULT_MAX_RPC_BW_MB_PER_SEC,
    DEFAULT_MAX_RPC_CALLS_PER_SEC, DEFAULT_MAX_TOKENS_PER_MINUTE,
};
use crate::protocol::VectorMode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Master Agent Manifest schema representing zero-trust capability permissions.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct AppManifest {
    pub app_id: String,
    pub description: String,
    pub version: String,

    #[serde(default)]
    pub privacy: Privacy,
    #[serde(default)]
    pub resources: Resources,
    #[serde(default)]
    pub memory_limits: MemoryLimits,
    #[serde(default)]
    pub file_system: FileSystem,
    #[serde(default)]
    pub network: Network,
    #[serde(default)]
    pub execution: Execution,
    #[serde(default)]
    pub ipc: Ipc,
    #[serde(default)]
    pub rag: Rag,
    #[serde(default)]
    pub rpc_limits: RpcLimits,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct RpcLimits {
    #[serde(default = "default_rpc_calls_per_sec")]
    pub max_rpc_calls_per_second: u32,
    #[serde(default = "default_rpc_bw_mb_per_sec")]
    pub max_rpc_bandwidth_mb_per_second: u32,
    #[serde(default = "default_max_concurrent_processes")]
    pub max_concurrent_processes: String,
    /// Seconds an idle Stateful Actor stays in RAM with an empty mailbox before being swept.
    /// Set to `0` to pin the Actor in RAM permanently until explicitly closed.
    #[serde(default = "default_actor_idle_ttl_secs")]
    pub actor_idle_ttl_secs: u64,
}

impl Default for RpcLimits {
    fn default() -> Self {
        Self {
            max_rpc_calls_per_second: default_rpc_calls_per_sec(),
            max_rpc_bandwidth_mb_per_second: default_rpc_bw_mb_per_sec(),
            max_concurrent_processes: default_max_concurrent_processes(),
            actor_idle_ttl_secs: default_actor_idle_ttl_secs(),
        }
    }
}

impl RpcLimits {
    /// Resolves `max_concurrent_processes`: `"auto"` maps to the host's physical CPU count
    /// (minimum 1), while an explicit integer string parses to that exact worker count.
    pub fn resolve_max_concurrent(&self, host_cpu_count: usize) -> usize {
        let trimmed = self.max_concurrent_processes.trim();
        if trimmed.eq_ignore_ascii_case("auto") {
            host_cpu_count.max(1)
        } else {
            trimmed
                .parse::<usize>()
                .ok()
                .filter(|&n| n >= 1)
                .unwrap_or_else(|| host_cpu_count.max(1))
        }
    }

    /// Maximum allowed RPC bandwidth in bytes per second.
    pub fn max_bandwidth_bytes_per_sec(&self) -> u64 {
        (self.max_rpc_bandwidth_mb_per_second as u64) * 1024 * 1024
    }
}

fn default_actor_idle_ttl_secs() -> u64 {
    DEFAULT_ACTOR_IDLE_TTL_SECS
}

fn default_rpc_calls_per_sec() -> u32 {
    DEFAULT_MAX_RPC_CALLS_PER_SEC
}

fn default_rpc_bw_mb_per_sec() -> u32 {
    DEFAULT_MAX_RPC_BW_MB_PER_SEC
}

fn default_max_concurrent_processes() -> String {
    DEFAULT_MAX_CONCURRENT_PROCESSES.to_string()
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct Privacy {
    pub enforce_pii_redaction: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Resources {
    pub allowed_models: Vec<String>,
    pub max_tokens_per_minute: u32,
    pub gpu_priority: String,

    #[serde(default = "default_true")]
    pub json_history: bool,

    #[serde(default = "default_false")]
    pub stateful_paging: bool,
}

impl Default for Resources {
    fn default() -> Self {
        Self {
            allowed_models: Vec::new(),
            max_tokens_per_minute: DEFAULT_MAX_TOKENS_PER_MINUTE,
            gpu_priority: "normal".to_string(),
            json_history: true,
            stateful_paging: false,
        }
    }
}

fn default_false() -> bool {
    false
}

fn default_true() -> bool {
    true
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct MemoryLimits {
    /// The maximum conversational context before the AI gets confused (e.g., 8192 tokens).
    pub max_json_tokens: u32,

    /// The physical SSD/VRAM size limit for the frozen brain state (e.g., 1024 MB = 1 GB).
    pub max_kv_cache_mb: u32,

    /// If either of the above limits are hit, should ORE summarize the history?
    pub auto_summarize_on_cap: bool,
}

impl Default for MemoryLimits {
    fn default() -> Self {
        Self {
            max_json_tokens: DEFAULT_MAX_JSON_TOKENS,
            max_kv_cache_mb: DEFAULT_MAX_KV_CACHE_MB,
            auto_summarize_on_cap: true,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct FileSystem {
    pub allowed_read_paths: Vec<String>,
    pub allowed_write_paths: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct Network {
    pub network_enabled: bool,
    pub allow_localhost_access: bool,
    #[serde(default)]
    pub rules: Vec<NetworkRule>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct NetworkRule {
    pub domain: String,
    pub allowed_methods: Vec<String>,
    pub allowed_paths: Vec<String>,
    /// Headers the kernel adds to requests this rule allows, e.g.
    /// `Authorization = "Bearer ${ORE_SECRET_STRIPE}"`. `${NAME}` placeholders are
    /// resolved on the kernel host (env var, then `<ore_dir>/secrets.env`), so the
    /// secret never enters the sandbox.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inject_headers: BTreeMap<String, String>,
}

/// Prefix every secret a manifest may reference must start with. A manifest is a
/// downloadable file, so it must not be able to name arbitrary kernel env vars.
pub const SECRET_NAME_PREFIX: &str = "ORE_SECRET_";

/// Headers a rule may not inject: they control framing or routing of the request itself.
const FORBIDDEN_INJECT_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "upgrade",
    "te",
    "trailer",
    "keep-alive",
    "proxy-connection",
];

/// True if `name` is an allowed secret name: `ORE_SECRET_` followed by `[A-Z0-9_]+`.
pub fn is_valid_secret_name(name: &str) -> bool {
    name.strip_prefix(SECRET_NAME_PREFIX).is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    })
}

/// Parses `<ore_dir>/secrets.env`: `KEY=value` lines, blank lines and `#` comments allowed,
/// an optional leading `export`, and one pair of matching surrounding quotes stripped from
/// values. Returns the `ORE_SECRET_*` secrets and the names of other keys, which are ignored.
/// Shared by the kernel and `ore manifest`, so both read the file the same way.
pub fn parse_secrets_env(text: &str) -> (BTreeMap<String, String>, Vec<String>) {
    let mut secrets = BTreeMap::new();
    let mut ignored = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().trim_start_matches("export ").trim();
        let mut value = value.trim();
        if value.len() >= 2
            && ((value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\'')))
        {
            value = &value[1..value.len() - 1];
        }
        if is_valid_secret_name(key) {
            secrets.insert(key.to_string(), value.to_string());
        } else {
            ignored.push(key.to_string());
        }
    }
    (secrets, ignored)
}

/// Splits a header template into literal text and `${NAME}` placeholders.
fn template_parts(template: &str) -> Result<Vec<(bool, &str)>, String> {
    let mut parts = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find("${") {
        if start > 0 {
            parts.push((false, &rest[..start]));
        }
        let after = &rest[start + 2..];
        let end = after
            .find('}')
            .ok_or_else(|| format!("unterminated '${{' in header template '{}'", template))?;
        let name = &after[..end];
        if !is_valid_secret_name(name) {
            return Err(format!(
                "'${{{}}}' is not an allowed secret name (must be {}[A-Z0-9_]+)",
                name, SECRET_NAME_PREFIX
            ));
        }
        parts.push((true, name));
        rest = &after[end + 1..];
    }
    if !rest.is_empty() {
        parts.push((false, rest));
    }
    Ok(parts)
}

/// The secret names a header template references, in order.
pub fn template_secret_names(template: &str) -> Result<Vec<String>, String> {
    Ok(template_parts(template)?
        .into_iter()
        .filter(|(is_secret, _)| *is_secret)
        .map(|(_, name)| name.to_string())
        .collect())
}

/// Renders a header template, resolving each `${NAME}` with `lookup`.
/// Errors name the missing secret, never a value.
pub fn render_header_template(
    template: &str,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<String, String> {
    let mut out = String::new();
    for (is_secret, text) in template_parts(template)? {
        if is_secret {
            let value = lookup(text).ok_or_else(|| format!("secret '{}' is not set", text))?;
            out.push_str(&value);
        } else {
            out.push_str(text);
        }
    }
    Ok(out)
}

/// RFC 9110 token characters, the only ones allowed in a header name.
fn is_header_token(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Checks one `inject_headers` entry: a valid, injectable header name and a template whose
/// placeholders are closed and name `ORE_SECRET_*` secrets. Used by manifest validation
/// and by `ore manifest`, so both apply the same rules.
pub fn validate_inject_header(name: &str, template: &str) -> Result<(), String> {
    if !is_header_token(name) {
        return Err(format!("'{}' is not a valid header name", name));
    }
    if FORBIDDEN_INJECT_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
        return Err(format!("'{}' cannot be injected", name));
    }
    template_parts(template).map(|_| ())
}

impl NetworkRule {
    /// Every secret this rule's `inject_headers` reference, deduplicated.
    /// Templates that don't parse contribute nothing (validation reports them).
    pub fn secret_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .inject_headers
            .values()
            .filter_map(|t| template_secret_names(t).ok())
            .flatten()
            .collect();
        names.sort();
        names.dedup();
        names
    }

    fn validate_inject_headers(&self) -> Result<(), String> {
        if self.inject_headers.is_empty() {
            return Ok(());
        }
        if self.domain.trim() == "*" {
            return Err(
                "FATAL: a '*' domain rule cannot use 'inject_headers'. Bind credentials to a named domain."
                    .to_string(),
            );
        }
        for (name, template) in &self.inject_headers {
            validate_inject_header(name, template)
                .map_err(|e| format!("FATAL: 'inject_headers' for '{}': {}.", self.domain, e))?;
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Execution {
    #[serde(default)]
    pub can_execute_shell: bool,
    #[serde(default = "default_true")]
    pub can_execute_wasm: bool,
    #[serde(default)]
    pub is_coding_agent: bool,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub allowed_language_runtimes: Vec<String>,

    #[serde(default = "default_cpu_instructions")]
    pub max_cpu_instructions: u64,
}

impl Default for Execution {
    fn default() -> Self {
        Self {
            can_execute_shell: false,
            can_execute_wasm: true,
            is_coding_agent: false,
            allowed_tools: Vec::new(),
            allowed_language_runtimes: Vec::new(),
            max_cpu_instructions: DEFAULT_FUEL_LIMIT,
        }
    }
}

fn default_cpu_instructions() -> u64 {
    DEFAULT_FUEL_LIMIT
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Ipc {
    #[serde(default)]
    pub allowed_agent_targets: Vec<String>,

    #[serde(default)]
    pub allowed_semantic_pipes: Vec<String>,

    #[serde(default = "default_true")]
    pub semantic_persistence: bool,

    #[serde(default = "default_false")]
    pub allow_time_decay: bool,
}

impl Default for Ipc {
    fn default() -> Self {
        Self {
            allowed_agent_targets: Vec::new(),
            allowed_semantic_pipes: Vec::new(),
            semantic_persistence: true,
            allow_time_decay: false,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Rag {
    #[serde(default = "default_true")]
    pub enable_hybrid: bool,
    #[serde(default = "default_confidence_threshold")]
    pub confidence_threshold: f32,
    #[serde(default)]
    pub crag_fallback_tool: Option<String>,
    #[serde(default)]
    pub enable_hyde: bool,
    #[serde(default)]
    pub auto_rag: bool,
    #[serde(default)]
    pub vector_mode: VectorMode,
    #[serde(default = "default_max_hot_chunks")]
    pub max_hot_chunks: usize,
}

impl Default for Rag {
    fn default() -> Self {
        Self {
            enable_hybrid: true,
            confidence_threshold: 0.70,
            crag_fallback_tool: None,
            enable_hyde: false,
            auto_rag: false,
            vector_mode: VectorMode::Auto,
            max_hot_chunks: 10_000,
        }
    }
}

fn default_max_hot_chunks() -> usize {
    10_000
}

fn default_confidence_threshold() -> f32 {
    0.70
}

impl AppManifest {
    /// Whether this agent may run `model`. `"*"` in `allowed_models` allows every model.
    /// Names match with `:` and `-` treated alike (`qwen2.5:0.5b` == `qwen2.5-0.5b`),
    /// since that's how models are stored on disk.
    pub fn allows_model(&self, model: &str) -> bool {
        let wanted = model.trim().replace(':', "-");
        self.resources
            .allowed_models
            .iter()
            .any(|m| m == "*" || m.trim().replace(':', "-") == wanted)
    }

    /// The first concrete model in `allowed_models` (skipping the `"*"` wildcard).
    pub fn default_model(&self) -> Option<&str> {
        self.resources
            .allowed_models
            .iter()
            .map(|m| m.as_str())
            .find(|m| *m != "*")
    }

    /// Validates core invariant rules for the manifest.
    pub fn validate(&self) -> Result<(), String> {
        if self.app_id.trim().is_empty() {
            return Err("FATAL: 'app_id' cannot be empty.".to_string());
        }

        // RULE 1: The Immutable Anchor
        if self.resources.stateful_paging && !self.resources.json_history {
            return Err("FATAL: 'stateful_paging' cannot be true if 'json_history' is false. \
                        ORE requires JSON fallbacks to prevent KV-Cache corruption and to perform memory compaction.".to_string());
        }

        // RULE 2: Non-Zero Budgets
        if self.resources.max_tokens_per_minute == 0 {
            return Err(
                "FATAL: 'max_tokens_per_minute' cannot be 0. Agent would be permanently frozen."
                    .to_string(),
            );
        }

        if self.resources.stateful_paging && self.memory_limits.max_kv_cache_mb == 0 {
            return Err("FATAL: 'max_kv_cache_mb' cannot be 0. Give the agent at least some physical VRAM space.".to_string());
        }

        // RULE 3: Credentials are bound to named domains, safe headers, and ORE_SECRET_* names.
        for rule in &self.network.rules {
            rule.validate_inject_headers()?;
        }

        // RULE 4: ORE-RPC Physics Limits
        if self.rpc_limits.max_rpc_calls_per_second == 0 {
            return Err("FATAL: 'max_rpc_calls_per_second' cannot be 0.".to_string());
        }
        if self.rpc_limits.max_rpc_bandwidth_mb_per_second == 0 {
            return Err("FATAL: 'max_rpc_bandwidth_mb_per_second' cannot be 0.".to_string());
        }
        let conc = self.rpc_limits.max_concurrent_processes.trim();
        if !conc.eq_ignore_ascii_case("auto") && conc.parse::<usize>().ok().is_none_or(|n| n == 0) {
            return Err(format!(
                "FATAL: 'max_concurrent_processes' must be \"auto\" or a positive integer, got '{}'.",
                conc
            ));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_valid_manifest() {
        let mut manifest = AppManifest {
            app_id: "test_agent".to_string(),
            ..Default::default()
        };
        manifest.resources.max_tokens_per_minute = 1000;
        assert!(manifest.validate().is_ok());
    }

    #[test]
    fn test_empty_app_id_invalid() {
        let manifest = AppManifest::default();
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn test_allows_model() {
        let mut manifest = AppManifest::default();
        manifest.resources.allowed_models = vec!["qwen2.5:0.5b".to_string()];
        assert!(manifest.allows_model("qwen2.5:0.5b"));
        assert!(manifest.allows_model("qwen2.5-0.5b"));
        assert!(!manifest.allows_model("llama3.2:1b"));

        manifest.resources.allowed_models.clear();
        assert!(!manifest.allows_model("qwen2.5:0.5b"));

        manifest.resources.allowed_models = vec!["*".to_string()];
        assert!(manifest.allows_model("anything:7b"));
    }

    #[test]
    fn test_default_model_skips_wildcard() {
        let mut manifest = AppManifest::default();
        manifest.resources.allowed_models = vec!["*".to_string(), "llama3.2:1b".to_string()];
        assert_eq!(manifest.default_model(), Some("llama3.2:1b"));

        manifest.resources.allowed_models = vec!["*".to_string()];
        assert_eq!(manifest.default_model(), None);
    }

    fn manifest_with_rule(domain: &str, headers: &[(&str, &str)]) -> AppManifest {
        let mut manifest = AppManifest {
            app_id: "agent".to_string(),
            ..Default::default()
        };
        manifest.network.rules.push(NetworkRule {
            domain: domain.to_string(),
            allowed_methods: vec!["GET".to_string()],
            allowed_paths: vec!["*".to_string()],
            inject_headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        });
        manifest
    }

    #[test]
    fn test_inject_headers_valid() {
        let m = manifest_with_rule(
            "api.stripe.com",
            &[("Authorization", "Bearer ${ORE_SECRET_STRIPE}")],
        );
        assert!(m.validate().is_ok());
        assert_eq!(m.network.rules[0].secret_names(), ["ORE_SECRET_STRIPE"]);
    }

    #[test]
    fn test_inject_headers_on_wildcard_domain_invalid() {
        let m = manifest_with_rule("*", &[("Authorization", "Bearer ${ORE_SECRET_X}")]);
        assert!(m.validate().is_err());
    }

    #[test]
    fn test_inject_headers_bad_header_names_invalid() {
        for name in ["Host", "content-length", "Bad Header", "", "x\r\ny"] {
            let m = manifest_with_rule("api.x.com", &[(name, "${ORE_SECRET_X}")]);
            assert!(m.validate().is_err(), "{:?}", name);
        }
    }

    #[test]
    fn test_inject_headers_bad_placeholders_invalid() {
        for template in [
            "Bearer ${AWS_SECRET_ACCESS_KEY}",
            "Bearer ${ORE_SECRET_}",
            "Bearer ${ore_secret_x}",
            "Bearer ${ORE_SECRET_X",
        ] {
            let m = manifest_with_rule("api.x.com", &[("Authorization", template)]);
            assert!(m.validate().is_err(), "{}", template);
        }
    }

    #[test]
    fn test_parse_secrets_env() {
        let (secrets, ignored) = parse_secrets_env(
            "# stripe\n\
             ORE_SECRET_STRIPE=sk_test_abc=def\n\
             \n\
             export ORE_SECRET_QUOTED=\"with spaces\"\n\
             ORE_SECRET_SINGLE='x'\n\
             AWS_SECRET_ACCESS_KEY=nope\n\
             not a pair\n",
        );
        assert_eq!(secrets["ORE_SECRET_STRIPE"], "sk_test_abc=def");
        assert_eq!(secrets["ORE_SECRET_QUOTED"], "with spaces");
        assert_eq!(secrets["ORE_SECRET_SINGLE"], "x");
        assert_eq!(secrets.len(), 3);
        assert_eq!(ignored, ["AWS_SECRET_ACCESS_KEY"]);
    }

    #[test]
    fn test_render_header_template() {
        let lookup = |name: &str| match name {
            "ORE_SECRET_USER" => Some("alice".to_string()),
            "ORE_SECRET_PASS" => Some("s3cr$t".to_string()),
            _ => None,
        };
        assert_eq!(
            render_header_template("${ORE_SECRET_USER}:${ORE_SECRET_PASS}", lookup).unwrap(),
            "alice:s3cr$t"
        );
        assert_eq!(
            render_header_template("static-$value", lookup).unwrap(),
            "static-$value"
        );
        let err = render_header_template("Bearer ${ORE_SECRET_MISSING}", lookup).unwrap_err();
        assert!(err.contains("ORE_SECRET_MISSING"));
    }

    #[test]
    fn test_paging_without_json_invalid() {
        let mut manifest = AppManifest {
            app_id: "agent_x".to_string(),
            ..Default::default()
        };
        manifest.resources.stateful_paging = true;
        manifest.resources.json_history = false;
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn test_rpc_limits_defaults_and_resolution() {
        let manifest = AppManifest {
            app_id: "rpc_agent".to_string(),
            ..Default::default()
        };
        assert_eq!(manifest.rpc_limits.max_rpc_calls_per_second, 1000);
        assert_eq!(manifest.rpc_limits.max_rpc_bandwidth_mb_per_second, 500);
        assert_eq!(manifest.rpc_limits.max_concurrent_processes, "auto");
        assert_eq!(manifest.rpc_limits.resolve_max_concurrent(16), 16);
        assert!(manifest.validate().is_ok());

        let mut custom = manifest.clone();
        custom.rpc_limits.max_concurrent_processes = "8".to_string();
        assert_eq!(custom.rpc_limits.resolve_max_concurrent(16), 8);
        assert!(custom.validate().is_ok());
    }

    #[test]
    fn test_rpc_limits_validation_rejects_zero_or_invalid() {
        let mut m = AppManifest {
            app_id: "rpc_agent".to_string(),
            ..Default::default()
        };
        m.rpc_limits.max_rpc_calls_per_second = 0;
        assert!(m.validate().is_err());

        let mut m2 = AppManifest {
            app_id: "rpc_agent".to_string(),
            ..Default::default()
        };
        m2.rpc_limits.max_rpc_bandwidth_mb_per_second = 0;
        assert!(m2.validate().is_err());

        for bad in ["0", "-4", "unlimited"] {
            let mut m3 = AppManifest {
                app_id: "rpc_agent".to_string(),
                ..Default::default()
            };
            m3.rpc_limits.max_concurrent_processes = bad.to_string();
            assert!(m3.validate().is_err(), "expected error for '{}'", bad);
        }
    }
}
