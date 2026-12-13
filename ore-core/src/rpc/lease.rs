//! Stateful Actor Capability URIs & Idle-TTL Lease Management
//!
//! Manages the lifecycle of Level-2 Stateful Actor instances (`Store` + `Instance`).
//! - Fast Path: Explicit RAII Drop (`drop_lease`) frees the Actor immediately.
//! - Slow Path: Idle-TTL Sweeper (`sweep_idle_actors`) reclaims orphaned Actors only when
//!   their mailbox is completely empty (`in_flight == 0`) and `last_active.elapsed() >= idle_ttl`.
//! - Touch-on-Call: Every RPC invocation automatically refreshes `last_active` (zero heartbeat spam).

use dashmap::DashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// A globally unique capability handle to a Stateful Actor living in a specific Ore Kernel node.
/// Format: `ore://<node-id>/res/<uuid>` (e.g., `ore://local/res/7f8a9b2c-...`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityUri {
    pub node_id: String,
    pub resource_id: String,
}

impl CapabilityUri {
    pub fn new(node_id: impl Into<String>, resource_id: impl Into<String>) -> Self {
        Self {
            node_id: node_id.into(),
            resource_id: resource_id.into(),
        }
    }

    pub fn local(resource_id: impl Into<String>) -> Self {
        Self::new("local", resource_id)
    }

    /// Parses `ore://<node_id>/res/<resource_id>`.
    pub fn parse(uri: &str) -> Option<Self> {
        let rest = uri.trim().strip_prefix("ore://")?;
        let (node_id, res_part) = rest.split_once("/res/")?;
        if node_id.is_empty() || res_part.is_empty() {
            return None;
        }
        Some(Self {
            node_id: node_id.to_string(),
            resource_id: res_part.to_string(),
        })
    }

    /// Returns true if this URI points to the local Ore Kernel node.
    pub fn is_local(&self) -> bool {
        let n = self.node_id.to_ascii_lowercase();
        n == "local"
            || n == "localhost"
            || n == "127.0.0.1"
            || n.starts_with("localhost:")
            || n.starts_with("127.0.0.1:")
    }
}

impl fmt::Display for CapabilityUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ore://{}/res/{}", self.node_id, self.resource_id)
    }
}

/// Lifecycle metadata for a live Stateful Actor instance.
#[derive(Clone)]
pub struct ActorLease {
    pub resource_id: String,
    pub owner_app: String,
    pub tool_name: String,
    /// `0` means pinned in RAM permanently until explicitly closed.
    pub idle_ttl_secs: u64,
    pub last_active: Instant,
    /// Number of RPC requests currently queued in the Actor's mailbox or actively executing.
    /// While `in_flight > 0`, the Actor has 100% immunity from Idle-TTL eviction.
    pub in_flight: Arc<AtomicUsize>,
}

/// Kept as a type alias for backward compatibility.
pub type ResourceLease = ActorLease;

pub struct LeaseManager {
    leases: DashMap<String, ActorLease>,
}

impl Default for LeaseManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LeaseManager {
    pub fn new() -> Self {
        Self {
            leases: DashMap::new(),
        }
    }

    /// Registers a newly spawned Stateful Actor and returns its `(resource_id, CapabilityUri)`.
    pub fn register_actor(
        &self,
        owner_app: &str,
        tool_name: &str,
        idle_ttl_secs: u64,
        in_flight: Arc<AtomicUsize>,
    ) -> (String, CapabilityUri) {
        let resource_id = uuid::Uuid::new_v4().to_string();
        let lease = ActorLease {
            resource_id: resource_id.clone(),
            owner_app: owner_app.to_string(),
            tool_name: tool_name.to_string(),
            idle_ttl_secs,
            last_active: Instant::now(),
            in_flight,
        };
        self.leases.insert(resource_id.clone(), lease);
        let uri = CapabilityUri::local(resource_id.clone());
        (resource_id, uri)
    }

    /// Touch-on-Call: automatically stamps `last_active = Instant::now()` whenever an RPC
    /// call completes on this Actor. No client heartbeat traffic required.
    pub fn touch(&self, resource_id: &str) -> bool {
        if let Some(mut lease) = self.leases.get_mut(resource_id) {
            lease.last_active = Instant::now();
            true
        } else {
            false
        }
    }

    /// Fast-Path RAII Drop: removes the lease immediately when `ore_rpc_close` or `DELETE /rpc/res/:id` is called.
    pub fn drop_lease(&self, resource_id: &str) -> Option<ActorLease> {
        self.leases.remove(resource_id).map(|(_, lease)| lease)
    }

    /// Slow-Path Idle-TTL Sweeper: returns the `resource_id`s of Actors whose mailbox is empty
    /// (`in_flight == 0`) AND whose `last_active` has exceeded `idle_ttl_secs` (`> 0`).
    pub fn sweep_idle_actors(&self) -> Vec<String> {
        let now = Instant::now();
        let mut expired = Vec::new();

        self.leases.retain(|res_id, lease| {
            // Pinned actors (idle_ttl_secs == 0) never expire automatically.
            if lease.idle_ttl_secs == 0 {
                return true;
            }
            // In-Flight Mailbox Immunity: never evict an Actor that is executing or has queued work.
            if lease.in_flight.load(Ordering::Acquire) > 0 {
                return true;
            }
            let ttl = Duration::from_secs(lease.idle_ttl_secs);
            let is_alive = now.saturating_duration_since(lease.last_active) < ttl;
            if !is_alive {
                crate::kprintln!(
                    "-> [ORE-RPC GC] Idle Actor '{}' (tool '{}', owner '{}') exceeded TTL ({}s). Reclaiming RAM.",
                    res_id,
                    lease.tool_name,
                    lease.owner_app,
                    lease.idle_ttl_secs
                );
                expired.push(res_id.clone());
            }
            is_alive
        });

        expired
    }

    pub fn active_count(&self) -> usize {
        self.leases.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_uri_parses_and_detects_locality() {
        let uri = CapabilityUri::parse("ore://local/res/abc-123").unwrap();
        assert_eq!(uri.node_id, "local");
        assert_eq!(uri.resource_id, "abc-123");
        assert!(uri.is_local());

        let remote = CapabilityUri::parse("ore://10.0.0.42:6767/res/xyz-999").unwrap();
        assert!(!remote.is_local());
        assert_eq!(remote.to_string(), "ore://10.0.0.42:6767/res/xyz-999");
    }

    #[test]
    fn in_flight_mailbox_immunity_protects_busy_actor_from_sweeper() {
        let mgr = LeaseManager::new();
        let in_flight = Arc::new(AtomicUsize::new(1)); // 1 request in mailbox
        let (res_id, _) = mgr.register_actor("agent_a", "vector_db", 1, Arc::clone(&in_flight));

        std::thread::sleep(Duration::from_millis(1100));
        // Even though 1.1s > 1s TTL, in_flight == 1 protects the Actor!
        assert!(mgr.sweep_idle_actors().is_empty());
        assert_eq!(mgr.active_count(), 1);

        // Once the mailbox drains (in_flight == 0) and TTL elapses, it sweeps cleanly.
        in_flight.store(0, Ordering::Release);
        let swept = mgr.sweep_idle_actors();
        assert_eq!(swept, vec![res_id]);
        assert_eq!(mgr.active_count(), 0);
    }

    #[test]
    fn pinned_actor_with_zero_ttl_never_expires() {
        let mgr = LeaseManager::new();
        let in_flight = Arc::new(AtomicUsize::new(0));
        let (res_id, _) = mgr.register_actor("agent_a", "vector_db", 0, in_flight);
        assert!(mgr.sweep_idle_actors().is_empty());
        assert!(mgr.drop_lease(&res_id).is_some());
    }
}
