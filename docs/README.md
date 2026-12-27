# Ore Documentation

> **The Manual for the Kernel.**
> This folder contains everything you need to understand how Ore works internally, how to configure it, how to extend it, and how to build on top of it.

## Where to Start

| You want to... | Read this |
|---|---|
| **Know why Ore exists** | [Why Ore?](./why-ore.md) |
| **Get Ore running** | [Getting Started](./getting-started.md) |
| **Understand the big picture** | [Architecture](./architecture.md) |
| **Configure the kernel** | [Configuration Reference](./configuration.md) |
| **Use the CLI** | [CLI Reference](./cli-reference.md) |
| **Hit the HTTP API** | [API Reference](./api-reference.md) |
| **Write a secure manifest** | [Manifest Reference](./manifest-reference.md) |
| **Understand the security model and its limits** | [Security Model](./security-model.md) |
| **Build dynamic WASM plugins** | [Building Plugins](./building-plugins.md) |
| **Build ORE-RPC tools & actors** | [Building ORE-RPC Tools](./building-rpc-tools.md) |
| **Add a new driver or model** | [Extending Ore](./extending-ore.md) |
| **See measured performance** | [Benchmarks](./benchmarks.md) |
| **Understand guest runtimes & Inception** | [Guest Runtimes](../guests/README.md) |

## Kernel Internals

Deep-dives into each subsystem for contributors who want to understand Ore's brain before touching the code.

| Subsystem | Source | Doc |
|---|---|---|
| Context Firewall | `ore-core/src/firewall.rs` | [Deep Dive](./kernel-internals/context-firewall.md) |
| GPU Scheduler | `ore-core/src/scheduler.rs` | [Deep Dive](./kernel-internals/gpu-scheduler.md) |
| Memory Management | `ore-core/src/memory.rs` | [Deep Dive](./kernel-internals/memory-management.md) |
| IPC & Cognitive MMU | `ore-core/src/ipc/` | [Deep Dive](./kernel-internals/ipc-and-semantic-bus.md) |
| Hardware Abstraction Layer | `ore-core/src/driver.rs` | [Deep Dive](./kernel-internals/hardware-abstraction-layer.md) |
| Native Candle Engine | `ore-core/src/inference/native/` | [Deep Dive](./kernel-internals/native-candle-engine.md) |
| Polyglot Memory Fusion | `ore-core/src/linker/` | [Deep Dive](./kernel-internals/polyglot-memory-fusion.md) |
| ORE-RPC & Stateful Actors | `ore-core/src/rpc/` | [Deep Dive](./kernel-internals/ore-rpc.md) |
| Zero-Trust WASM Sandbox | `ore-core/src/sandbox/` | [Deep Dive](./kernel-internals/wasm-sandbox.md) |

## Crate Map

```text
ore-system/
├── ore-common/     Shared foundation crate (protocol DTOs, paths, constants, manifest schema)
├── ore-core/       Kernel logic (Cognitive MMU, sandbox, firewall, multi-tenant scheduler, wasmtime runtime)
│   ├── ipc/        Message Bus + Cognitive MMU (hybrid search, CoW pipes, Modes A/B/C, persistence)
│   ├── sandbox/    Modular Zero-Trust WASM Sandbox (AOT, VFS, Layer 7 network proxy, crypto portal)
│   ├── linker/     ore-ld: WebAssembly Dynamic Linker & Memory Fusion Engine
│   └── rpc/        ore-rpc: Shared-nothing cross-sandbox memcpy, Stateful Actors, streams & rate limiter
├── ore-server/     Axum HTTP daemon (routes, auth middleware, state)
│   ├── execution/  Modular Execution Engine (Tool, Script, Shell dispatch)
│   ├── handlers/   HTTP/WS route handlers (system, inference, ipc, rpc)
│   └── shims/      Runtime polyfills (CommonJS require bridge, Python WASI bootstrap)
├── ore-cli/        Interactive CLI tool (ore init, ore mktool, ore run) + C/Zig SDK headers (`ore.h`, `ore.zig`)
├── ore-sys/        Rust SDK for ore-ld (`Plugin`, `ore_bind!`, `ore_export!`) and ore-rpc (`rpc::*`, `Actor`, `Stream`, macros)
├── guests/         WebAssembly guest runtimes (`system-py.wasm`, `system-js.wasm`) & native C bridges (`_ore`, `__ore__`)
├── tests/          Tool sources for Memory Fusion, plugin lifecycle & sandbox security tests
├── examples/       Python agents and test runners (e.g. wasm_agents/run_inception.py, run_plugin_lifecycle.py)
└── manifests/      Agent permission manifests (.toml)

Runtime data lives in the Ore base directory (`$ORE_DIR`, or `~/.ore`): tools/, plugins/, models/, memory/, runtimes/.
```

## Contributing

Read [CONTRIBUTING.md](../CONTRIBUTING.md) for the code of conduct and PR process. Join us on [Discord](https://discord.com/channels/1477053099494342755/1477053558879686737) - we hang out in `#dev-core`.
