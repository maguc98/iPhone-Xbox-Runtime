# IXR Architecture (Draft)

## Guiding strategy

IXR is planned as a native iOS ARM64 runtime, not a whole-PC emulator. Native runtime code should compile for the iOS device target. Platform-specific compatibility work is isolated behind interfaces.

The project will only reuse VIctory components after source, dependency, licensing, and target-platform audits. Reuse is a hypothesis—not a claim that the current project builds on iOS.

## Layers

1. App shell (Swift/SwiftUI): lifecycle, controls, diagnostics, permissions, test UI.
2. iOS bridge: narrow C ABI or another verified bridge between Swift and Rust.
3. IXR runtime core (Rust): configuration, lifecycle, logging, subsystem orchestration.
4. Memory/resource services: explicit budgets, chunk streaming, decompression, cache policy.
5. Loader/compatibility research: test input loading and platform abstraction.
6. Graphics abstraction: backend-independent command/data interfaces.
7. Metal backend: native iOS rendering.

## Important distinction

Compiling IXR itself to ARM64 does not make an Xbox/Windows game binary ARM64-native. Any target binary compatibility, API compatibility, executable-code translation, or graphics-command translation is a separate research problem and must be evaluated independently.

## Proposed module boundaries

- ixr-core: lifecycle and configuration
- ixr-memory: budget tracking and pressure-aware policies
- ixr-resource: package index, chunks, decompression, cache
- ixr-loader: test loading interfaces
- ixr-graphics: renderer interfaces and common data types
- ixr-platform-ios: planned platform integration (initially outside the workspace until its iOS toolchain/build design is verified)
- ios/IXRApp: SwiftUI shell

## Platform rules

- Keep portable Rust code free of unconditional Windows APIs.
- Use explicit platform modules and feature gates.
- Do not make D3D12 a dependency of the portable core.
- Use Metal for the iOS backend.
- Avoid assuming unrestricted JIT/dynamic executable memory is available on iOS.
- Prefer testable interfaces and self-authored assets.
