// If they are compiling a plugin, we MUST strip the standard library
#![cfg_attr(feature = "plugin", no_std)]

// Allow memory allocation in no_std plugins
#[cfg(feature = "plugin")]
extern crate alloc;

#[cfg(feature = "host")]
pub mod host;

#[cfg(feature = "plugin")]
pub mod plugin;

// RPC is available to normal tools and host agents, but NOT dynamic memory-fusion plugins
#[cfg(not(feature = "plugin"))]
pub mod rpc;
