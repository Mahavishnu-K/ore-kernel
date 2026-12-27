//! ORE-RPC (Remote Procedure Call & Distributed Memory Hypervisor)
//!
//! This top-level subsystem manages the physical execution of Shared-Nothing
//! Microservices. It bridges isolated WebAssembly Sandboxes via raw memory copying
//! (memcpy), bypassing TCP/IP and JSON serialization completely.

pub mod lease;
pub mod manager;
pub mod memcpy;
pub mod rate_limiter;
pub mod stream;

pub use lease::{CapabilityUri, LeaseManager, ResourceLease};
pub use manager::RpcManager;
pub use memcpy::RpcMemcpy;
pub use rate_limiter::{ERR_RPC_RATE_LIMITED, RpcRateLimitError, RpcRateLimiter};
pub use stream::StreamManager;
