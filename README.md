# IXR — iPhone Xbox Runtime

**Experimental native iOS ARM64 runtime and compatibility research project.**

IXR explores a native iOS runtime architecture for studying x86-64 execution,
resource streaming, memory budgeting, and graphics translation. The loader now\nconnects bounded file-backed reads with the budgeted LRU cache. The initial
target device is the **iPhone 12 mini (A14, 4 GB RAM)**.

> **Status:** Research prototype. The repository contains a bounded x86-64
> interpreter subset, a file-backed IXRP research package reader, memory-budget
> primitives, and an iOS-native Metal backend with an offscreen triangle
> rendering diagnostic. BGRA8 CPU upload/readback and sampled-pixel validation
> are implemented as device-side diagnostics, but they have not yet been
> executed or pixel-verified on an iPhone. The project does not run GTA VI,
> contain game assets, or claim compatibility with any commercial game.

## Goals

- Build a native ARM64 runtime foundation for iOS.
- Audit the open-source VIctory project for reusable, platform-independent components.
- Separate portable core logic from Windows-specific APIs and graphics backends.
- Explore a Metal-based rendering backend, beginning with self-authored test shaders.
- Design bounded resource packages with on-demand loading and decompression.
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

## Bounded resource streaming\n\nThe loader exposes a cache-aware range-read helper over the file-backed IXRP\nreader. Reads use caller-owned output buffers, report cache hits, and remain\nsuccessful when cache pressure prevents retaining the requested chunk. Cache\ncopy insertion reserves shared MemoryBudget capacity before allocating the\ncache-owned copy. This integration uses the self-authored IXRP research format;\nit is not a commercial game archive parser.\n\n## iOS Metal hardware probe

A standalone SwiftUI app is now present at `ios/MetalProbe`. It renders an
offscreen triangle using Metal, waits for GPU completion, and reports GPU name,
corner/center BGRA pixels, and command status. This app currently probes the
native iOS Metal API independently; it is not bridged to the Rust backend.
GitHub Actions builds this probe for the iOS Simulator. Device execution still
requires installing/signing it on an iPhone.

## Bounded resource pipeline\n\nThe runtime can own file-backed IXRP package readers. Opening a package charges its index and a conservative estimate of retained hash-map storage to the runtime-wide memory budget. The package reader supports bounded chunk reads into a fixed decompression workspace and a caller-supplied decoder callback. Runtime shutdown drops package readers and releases their metadata reservations. The current package format is an IXR research fixture only; no GTA archive format or production game codec is implemented.\n\n## Current graphics diagnostic

The iOS-only MetalBackend can render the self-authored
crates/ixr-graphics/shaders/test_triangle.metal into an offscreen BGRA8 target.
It can upload tightly packed BGRA8 pixels, read pixels back to CPU memory, and
run validate_test_triangle to compare a center pixel with the cleared corner.
The readback path is capped at 16 MiB. The GPU command buffer is completed
before the renderer reads its output. This is not an on-screen demo and is not
considered device-validated until executed on Apple GPU hardware.

## Roadmap

1. **Phase 0 — Audit:** inspect VIctory architecture, dependencies, target/platform assumptions, and license.
2. **Phase 1 — Foundation:** create the Rust workspace and iOS app bridge skeleton.
3. **Phase 2 — Resource pipeline:** implement an indexed chunk package, compression, and on-demand loading.
4. **Phase 3 — Memory:** budgets, telemetry, cache policies, and pressure tests.
5. **Phase 4 — Graphics:** minimal native Metal rendering and backend abstraction.
6. **Phase 5 — Integration:** run a self-authored test scene and resource workload on device.

## Safety and scope

IXR is a compatibility/runtime research project. It will not distribute proprietary game binaries or assets. Any compatibility experiments will use legally obtained software and self-authored test inputs.

## License

License selection is pending. Until a license is added, the repository is not granted an open-source license by this README.
