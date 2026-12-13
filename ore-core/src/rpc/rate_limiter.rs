//! High-Speed Token-Bucket RPC Rate Limiter
//!
//! Protects the ORE Kernel CPU and RAM bus from runaway or malicious scripts
//! flooding `ore_rpc_call` or `POST /rpc`. Checks both calls/second and
//! bandwidth (bytes/second) in nanoseconds before allocating guest memory.

use dashmap::DashMap;
use ore_common::manifest::RpcLimits;
use std::fmt;
use std::time::Instant;

/// Syscall return code when an agent exceeds its `[rpc_limits]`.
pub const ERR_RPC_RATE_LIMITED: i32 = -7;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcRateLimitError {
    CallsExceeded {
        app_id: String,
        limit_per_sec: u32,
    },
    BandwidthExceeded {
        app_id: String,
        requested_bytes: usize,
        limit_mb_per_sec: u32,
    },
}

impl RpcRateLimitError {
    /// Returns the negative kernel error code (`-7`) for Wasm syscall traps.
    pub const fn code(&self) -> i32 {
        ERR_RPC_RATE_LIMITED
    }
}

impl fmt::Display for RpcRateLimitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CallsExceeded {
                app_id,
                limit_per_sec,
            } => write!(
                f,
                "ORE-RPC Rate Limit Exceeded for '{}': max {} calls/sec (code {})",
                app_id, limit_per_sec, ERR_RPC_RATE_LIMITED
            ),
            Self::BandwidthExceeded {
                app_id,
                requested_bytes,
                limit_mb_per_sec,
            } => write!(
                f,
                "ORE-RPC Bandwidth Limit Exceeded for '{}': payload {} bytes exceeds {} MB/sec quota (code {})",
                app_id, requested_bytes, limit_mb_per_sec, ERR_RPC_RATE_LIMITED
            ),
        }
    }
}

struct RpcBucket {
    call_tokens: f64,
    byte_tokens: f64,
    last_refill: Instant,
}

pub struct RpcRateLimiter {
    buckets: DashMap<String, RpcBucket>,
}

impl Default for RpcRateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl RpcRateLimiter {
    pub fn new() -> Self {
        Self {
            buckets: DashMap::new(),
        }
    }

    /// Checks if `app_id` has enough call and bandwidth tokens for a payload of `payload_bytes`.
    /// Refills tokens proportionally to elapsed time since the last call, and deducts 1 call
    /// plus `payload_bytes` if permitted.
    pub fn check_and_consume(
        &self,
        app_id: &str,
        payload_bytes: usize,
        limits: &RpcLimits,
    ) -> Result<(), RpcRateLimitError> {
        let max_calls = limits.max_rpc_calls_per_second.max(1) as f64;
        let max_bytes = limits.max_bandwidth_bytes_per_sec().max(1) as f64;
        let now = Instant::now();

        let mut entry = self
            .buckets
            .entry(app_id.to_string())
            .or_insert_with(|| RpcBucket {
                call_tokens: max_calls,
                byte_tokens: max_bytes,
                last_refill: now,
            });

        let bucket = entry.value_mut();
        let elapsed = now
            .saturating_duration_since(bucket.last_refill)
            .as_secs_f64();

        if elapsed > 0.0 {
            bucket.call_tokens = (bucket.call_tokens + elapsed * max_calls).min(max_calls);
            bucket.byte_tokens = (bucket.byte_tokens + elapsed * max_bytes).min(max_bytes);
            bucket.last_refill = now;
        }

        if bucket.call_tokens < 1.0 {
            return Err(RpcRateLimitError::CallsExceeded {
                app_id: app_id.to_string(),
                limit_per_sec: limits.max_rpc_calls_per_second,
            });
        }

        let needed_bytes = payload_bytes as f64;
        if bucket.byte_tokens < needed_bytes {
            return Err(RpcRateLimitError::BandwidthExceeded {
                app_id: app_id.to_string(),
                requested_bytes: payload_bytes,
                limit_mb_per_sec: limits.max_rpc_bandwidth_mb_per_second,
            });
        }

        bucket.call_tokens -= 1.0;
        bucket.byte_tokens -= needed_bytes;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn test_limits(calls_per_sec: u32, mb_per_sec: u32) -> RpcLimits {
        RpcLimits {
            max_rpc_calls_per_second: calls_per_sec,
            max_rpc_bandwidth_mb_per_second: mb_per_sec,
            max_concurrent_processes: "auto".to_string(),
            actor_idle_ttl_secs: Default::default(),
        }
    }

    #[test]
    fn allows_burst_up_to_call_limit_then_blocks_with_minus_seven() {
        let limiter = RpcRateLimiter::new();
        let limits = test_limits(5, 100);

        for i in 0..5 {
            assert!(
                limiter.check_and_consume("agent_a", 64, &limits).is_ok(),
                "call {} should succeed",
                i
            );
        }

        let err = limiter
            .check_and_consume("agent_a", 64, &limits)
            .expect_err("6th instant call must be rate-limited");
        assert_eq!(err.code(), ERR_RPC_RATE_LIMITED);
        assert!(matches!(err, RpcRateLimitError::CallsExceeded { .. }));
    }

    #[test]
    fn blocks_when_bandwidth_quota_is_exceeded() {
        let limiter = RpcRateLimiter::new();
        // 10 MB/sec quota, 1000 calls/sec quota
        let limits = test_limits(1000, 10);
        let six_mb = 6 * 1024 * 1024;

        // First 6 MB payload succeeds (4 MB remaining)
        assert!(
            limiter
                .check_and_consume("agent_bw", six_mb, &limits)
                .is_ok()
        );

        // Second 6 MB payload exceeds remaining 4 MB quota
        let err = limiter
            .check_and_consume("agent_bw", six_mb, &limits)
            .expect_err("second 6MB transfer must hit 10MB/s cap");
        assert_eq!(err.code(), ERR_RPC_RATE_LIMITED);
        assert!(matches!(err, RpcRateLimitError::BandwidthExceeded { .. }));
    }

    #[test]
    fn refills_tokens_after_time_elapses() {
        let limiter = RpcRateLimiter::new();
        // 20 calls/sec => 1 call refills every 50ms
        let limits = test_limits(20, 50);

        for _ in 0..20 {
            assert!(
                limiter
                    .check_and_consume("agent_refill", 16, &limits)
                    .is_ok()
            );
        }
        assert!(
            limiter
                .check_and_consume("agent_refill", 16, &limits)
                .is_err()
        );

        std::thread::sleep(Duration::from_millis(80));
        assert!(
            limiter
                .check_and_consume("agent_refill", 16, &limits)
                .is_ok(),
            "bucket should have refilled at least 1 token after 80ms"
        );
    }

    #[test]
    fn isolates_rate_limits_per_agent() {
        let limiter = RpcRateLimiter::new();
        let limits = test_limits(1, 10);

        assert!(
            limiter
                .check_and_consume("noisy_agent", 10, &limits)
                .is_ok()
        );
        assert!(
            limiter
                .check_and_consume("noisy_agent", 10, &limits)
                .is_err()
        );

        // Another agent is completely unaffected
        assert!(
            limiter
                .check_and_consume("quiet_agent", 10, &limits)
                .is_ok()
        );
    }
}
