pub mod crypto;

use super::state::ThreadJoinGuard;
use anyhow::Result;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

pub fn start_all(host_tmp_dir: &Path) -> Result<ThreadJoinGuard> {
    let stop_signal = Arc::new(AtomicBool::new(false));

    let crypto_handle = crypto::spawn_crypto_portal(host_tmp_dir, stop_signal.clone())?;

    Ok(ThreadJoinGuard::new(
        stop_signal,
        Some(crypto_handle),
    ))
}
