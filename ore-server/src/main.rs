pub mod execution;
pub mod handlers;
pub mod middleware;
pub mod payloads;
pub mod state;

use axum::{
    Router, middleware as axum_middleware,
    routing::{get, post},
};
use std::fs;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uuid::Uuid;

use ore_common::constants;
use ore_common::paths;
use ore_core::driver::InferenceDriver;
use ore_core::inference::external::ollama::OllamaDriver;
use ore_core::inference::native::NativeDriver;
use ore_core::ipc::{MessageBus, RateLimiter, SemanticBus};
use ore_core::kprintln;
use ore_core::registry::AppRegistry;
use ore_core::sandbox::WasmSandbox;
use ore_core::scheduler::GpuScheduler;

use crate::middleware::auth_middleware;
use crate::state::{KernelState, OreConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    kprintln!("=== ORE SYSTEM KERNEL BOOTING ===");

    let session_token = Uuid::new_v4().to_string();
    let token_path = paths::get_token_path();
    fs::write(&token_path, &session_token).expect("Failed to write security token.");
    kprintln!("-> [SECURITY] Master Token generated and secured to disk.");

    // Secrets for `inject_headers` must be loaded before manifests, which warn about missing ones.
    let secrets_path = paths::get_ore_dir().join("secrets.env");
    let loaded = ore_core::sandbox::net::secrets::load_secrets_file(&secrets_path);
    if loaded > 0 {
        kprintln!(
            "-> [SECURITY] Loaded {} injectable secret(s) from '{}': {}",
            loaded,
            secrets_path.display(),
            ore_core::sandbox::net::secrets::file_secret_names().join(", ")
        );
    }

    kprintln!("-> Sweeping /manifests for installed Apps...");
    let manifests_dir = paths::get_manifests_dir();
    let app_registry = AppRegistry::boot_load(manifests_dir.to_str().unwrap())
        .expect("FATAL: Failed to initialize App Registry");

    let config_path = paths::get_config_path();
    let config_str =
        fs::read_to_string(&config_path).expect("FATAL: ore.toml missing. Run 'ore init'");
    let config: OreConfig = toml::from_str(&config_str).unwrap();

    let driver: Arc<dyn InferenceDriver> = if config.system.engine == "native" {
        kprintln!("-> [BOOT] Engaging Native Candle Engine...");
        Arc::new(NativeDriver::new())
    } else {
        kprintln!("-> [BOOT] Engaging Ollama API Driver...");
        Arc::new(OllamaDriver::default())
    };

    let semantic_bus =
        SemanticBus::new(config.memory.cache_ttl_hours, config.memory.pipe_ttl_hours);

    let shared_semantic_bus = Arc::new(semantic_bus);

    let sandbox = WasmSandbox::new().expect("FATAL: Failed to boot WASM Sandbox");
    let shared_sandbox = Arc::new(sandbox);

    let mut scheduler_config = ore_core::scheduler::SchedulerConfig::default();
    for (model_name, model_config) in &config.models {
        if let Some(kv_override) = model_config.kv_cache_mb_per_1k {
            scheduler_config
                .model_overrides
                .insert(model_name.clone(), kv_override);
        }
    }

    let gpu_id: u32 = std::env::var("ORE_GPU_ID")
        .unwrap_or("0".to_string())
        .parse()
        .unwrap_or(0);
    let memory_provider: Box<dyn ore_core::scheduler::GpuMemoryProvider> =
        match ore_core::scheduler::NvmlGpuMemoryProvider::new(gpu_id) {
            Ok(nvml) => {
                crate::kprintln!(
                    "-> [BOOT] Hardware Detected: NVIDIA GPU (NVML VRAM Accounting Active)"
                );
                Box::new(nvml)
            }
            Err(_) => {
                crate::kprintln!(
                    "-> [BOOT] Hardware Detected: Apple Silicon / CPU (Unified Memory Accounting Active)"
                );
                Box::new(ore_core::scheduler::SystemMemoryProvider::new())
            }
        };

    let scheduler = Arc::new(GpuScheduler::new(
        Arc::clone(&driver),
        memory_provider,
        scheduler_config,
    ));

    // configuration
    let shared_state = Arc::new(KernelState {
        driver,
        scheduler,
        embedder_lock: Arc::new(Mutex::new(())),
        registry: app_registry,
        semantic_bus: Arc::clone(&shared_semantic_bus),
        message_bus: MessageBus::new(),
        rate_limiter: RateLimiter::new(),
        auth_token: session_token,
        system_embedder: config.system.embedder.clone(),
        embedder_keep_alive: Duration::from_secs(config.system.embedder_keep_alive_secs),
        embedder_last_used: StdMutex::new(None),
        sandbox: shared_sandbox,
    });

    let app = Router::new()
        .route("/health", get(handlers::system::health_check))
        .route("/ps", get(handlers::system::process_status))
        .route("/ls", get(handlers::system::list_models))
        .route("/top", get(handlers::system::top_telemetry))
        .route("/kill/:app_id", get(handlers::system::kill_app))
        .route("/agents", get(handlers::system::list_agents))
        .route("/manifests", get(handlers::system::list_manifests))
        .route("/expel/:model", get(handlers::system::expel_model))
        .route("/pull/:model", get(handlers::system::pull_model))
        .route("/load/:model", get(handlers::system::load_model))
        .route("/clear/:app_id", get(handlers::system::clear_memory))
        .route("/infer", post(handlers::inference::infer))
        .route("/infer/:prompt", get(handlers::inference::infer_legacy))
        .route("/run", post(handlers::inference::run_user_inference))
        .route("/compact/:app_id", get(handlers::system::compact_memory))
        .route("/ipc/share", post(handlers::ipc::sys_share_context))
        .route("/ipc/search", post(handlers::ipc::sys_search_context))
        .route(
            "/ipc/pipe/raptor_build",
            post(handlers::ipc::sys_raptor_build),
        )
        .route("/ipc/send", post(handlers::ipc::ipc_send))
        .route("/ipc/listen/:app_id", get(handlers::ipc::ipc_listen))
        .route("/ipc/pipe/branch", post(handlers::ipc::sys_branch_pipe))
        .route("/ipc/pipe/diff", post(handlers::ipc::sys_diff_pipe))
        .route("/ipc/pipe/merge", post(handlers::ipc::sys_merge_pipe))
        .route("/execute", post(handlers::system::execute_tool))
        .route("/net/fetch", post(handlers::system::network_fetch))
        .route("/rpc", post(handlers::rpc::network_rpc))
        .route("/rpc/spawn", post(handlers::rpc::spawn_actor_handler))
        .route(
            "/rpc/res/:id",
            axum::routing::delete(handlers::rpc::drop_actor_handler),
        )
        .route(
            "/rpc/ws/:tool_name",
            get(handlers::rpc::websocket_stream_handler),
        )
        .layer(axum_middleware::from_fn_with_state(
            shared_state.clone(),
            auth_middleware,
        ))
        .with_state(shared_state.clone());

    let gc_bus = shared_state.semantic_bus.clone();
    let gc_driver = shared_state.driver.clone();
    let gc_sandbox = shared_state.sandbox.clone();

    // Background GC Loop
    tokio::spawn(async move {
        let mut tick_count = 0;
        loop {
            // Wake up every 1 minute
            tokio::time::sleep(tokio::time::Duration::from_secs(60)).await;

            // Flush agents idle for > 5 minutes
            let _ = gc_driver.flush_idle_memory(5).await;

            // Sweep idle Stateful RPC Actors whose empty-mailbox idle TTL has elapsed
            let _ = gc_sandbox.rpc_manager.sweep_idle_actors();

            tick_count += 1;
            // Run Semantic Bus GC every 60 minutes
            if tick_count >= 60 {
                println!("-> [SYSTEM] Running routine Semantic Memory GC...");
                gc_bus.run_garbage_collection();
                tick_count = 0;
            }
        }
    });

    // Embedder keep-alive: unload the embedder once it has been idle long enough.
    // Checked at a quarter of the keep-alive, so it unloads at most 25% late.
    let keep_alive = shared_state.embedder_keep_alive;
    if !keep_alive.is_zero() {
        kprintln!(
            "-> [BOOT] System Embedder keep-alive: {}s after last use.",
            keep_alive.as_secs()
        );
        let reaper_state = shared_state.clone();
        let tick = (keep_alive / 4).clamp(Duration::from_secs(1), Duration::from_secs(15));
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(tick);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                reaper_state.evict_idle_embedder().await;
            }
        });
    }

    let addr = format!(
        "{}:{}",
        constants::DEFAULT_SERVER_HOST,
        constants::DEFAULT_SERVER_PORT
    );
    kprintln!("=== ORE KERNEL IS ONLINE ===");
    kprintln!("Listening on http://{}", addr);

    let listener = TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;

    let _ = fs::remove_file(paths::get_token_path());
    Ok(())
}
