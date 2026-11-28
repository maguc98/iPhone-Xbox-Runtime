# IXR — iPhone Xbox Runtime

**Experimental native iOS ARM64 runtime and compatibility research project.**

IXR explores a native iOS runtime architecture for studying compatibility, resource streaming, memory budgeting, and graphics translation. The initial target device is the **iPhone 12 mini (A14, 4 GB RAM)**.

> **Status:** Research prototype — the x86-64 interpreter feasibility work and bounded resource pipeline are in progress. This branch adds file-backed IXRP range reads. The project does not run GTA VI, contain game assets, or claim compatibility with any commercial game.

## Goals

- Build a native ARM64 runtime foundation for iOS.
- Audit the open-source VIctory project for reusable, platform-independent components.
- Separate portable core logic from Windows-specific APIs and graphics backends.
- Explore a Metal-based rendering backend.
- Design compressed, chunked resource packages with on-demand loading/decompression.
- Establish conservative, measurable memory budgets for small iOS devices.
- Use self-authored test assets and test programs for early validation.

## Proposed architecture

- **IXR Core:** runtime lifecycle, configuration, diagnostics.
- **IXR Memory:** budget tracking, allocation policies, pressure handling.
- **IXR Resource:** resource index, chunked storage, decompression, cache/eviction.
- **IXR Loader:** test-program and data loading research.
- **IXR Graphics:** backend-independent graphics interfaces.
- **IXR Metal:** native Metal backend.
- **IXR Platform iOS:** iOS integration and app-facing bridge.
- **IXR App:** Swift/SwiftUI test shell.

## Roadmap

1. **Phase 0 — Audit:** inspect VIctory architecture, dependencies, target/platform assumptions, and license.
2. **Phase 1 — Foundation:** create the Rust workspace and iOS app bridge skeleton.
3. **Phase 2 — Resource pipeline:** implement an indexed chunk package, compression, and on-demand loading.
4. **Phase 3 — Memory:** budgets, telemetry, cache policies, and pressure tests.
5. **Phase 4 — Graphics:** minimal native Metal rendering and backend abstraction.
6. **Phase 5 — Integration:** run a self-authored test scene and resource workload on device.

## Repository structure (planned)

```
docs/        Architecture, audit, roadmap, memory budget
crates/      Rust workspace modules
ios/         iOS app shell and integration
tests/       Unit, integration, resource, memory, rendering tests
```

## Build and development

The initial work is architecture and compatibility research. Device builds require an Apple toolchain and appropriate signing. CI/build automation will be added after the first workspace skeleton is established.

## Safety and scope

IXR is a compatibility/runtime research project. It will not distribute proprietary game binaries or assets. Any compatibility experiments will use legally obtained software and self-authored test inputs.

## License

License selection is pending. Until a license is added, the repository is not granted an open-source license by this README.
