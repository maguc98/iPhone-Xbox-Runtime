# IXR — iPhone Xbox Runtime

**Experimental native iOS ARM64 runtime and compatibility research project.**

IXR explores a native iOS runtime architecture for studying x86-64 execution,
resource streaming, memory budgeting, and graphics translation. The loader now
connects bounded file-backed reads with the budgeted LRU cache. The initial
target device is the **iPhone 12 mini (A14, 4 GB RAM)**.

> **Status:** Research prototype. The repository contains a bounded x86-64
> interpreter subset, a file-backed IXRP research package reader, memory-budget
> primitives, and an iOS-native Metal backend with an offscreen triangle
> rendering diagnostic. The Rust Runtime → Metal triangle diagnostic has been
> pixel-verified on an iPhone 12 mini (A14). Persistent texture/buffer
> allocation and release controls are implemented in the current test build
> but still require device verification. The project does not run GTA VI,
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

## Bounded resource streaming

The loader exposes a cache-aware range-read helper over the file-backed IXRP
reader. Reads use caller-owned output buffers, report cache hits, and remain
successful when cache pressure prevents retaining the requested chunk. Cache
copy insertion reserves shared MemoryBudget capacity before allocating the
cache-owned copy. This integration uses the self-authored IXRP research format;
it is not a commercial game archive parser.

## iOS Metal hardware probe

A standalone SwiftUI app is present at `ios/MetalProbe` and is bridged through
C ABI to the persistent Rust Runtime and its Runtime-owned `GraphicsDevice<MetalBackend>`.
The app can start/stop Runtime, run an offscreen Metal triangle diagnostic,
and retain/release a GPU texture and storage buffer through shared-budget RAII
reservations.

The 64×64 Rust-to-Metal triangle diagnostic has been reported pixel-verified on
an iPhone 12 mini (Apple A14 GPU): clear pixel BGRA8 `[23, 14, 9, 255]`,
center pixel `[228, 196, 91, 255]`. Its temporary 16 KiB budget reservation
returned to zero after readback. This validates that diagnostic path on that
device; it does not establish sustained rendering performance or game
compatibility.

The next retained-resource probe allocates a 256×256 RGBA8 sampled texture
(262,144 estimated payload bytes) and a 64 KiB storage buffer (65,536 bytes),
then exposes an explicit release action. This new allocate/release path still
requires a fresh signed build and on-device verification. Budget numbers are
logical payload estimates; Metal row padding, metadata, and driver-private
allocations are not measured.

## Bounded resource pipeline

The runtime can own file-backed IXRP package readers and charge index metadata to its shared memory budget. A pure-Rust zlib-wrapped DEFLATE decoder and stored-chunk path decode into fixed budgeted workspaces. Validated in-memory chunk tables describe contiguous encoded and decoded ranges; the loader schedules only chunks intersecting a requested decoded range and caches decoded chunks in the budgeted LRU. Runtime shutdown releases package readers and their metadata reservations. The serialized package format is still IXRP v1 without an on-disk chunk-table representation, and no GTA archive format or GTA-specific codec is implemented.

The CPU probe can also execute a small raw x86-64 program stored as one IXRP resource while Runtime is running. It caps code at 64 KiB, reserves code and guest-memory bytes before allocation, and returns a compact register report. This is an interpreter fixture path, not a Windows process loader or commercial-game runtime.

## HLE guest-shim dispatch probe

The Phase 10.10 research path connects the Runtime-owned HLE import registry to
PE32+ name and ordinal imports. Registered API IDs map to guest shim addresses,
which are checked against executable guest-page permissions before use. PE
import resolution validates all imports and IAT destinations before committing
the table writes.

The bounded x86-64 interpreter now supports indirect `CALL r/m64` into a
separately mapped executable guest region. Instruction fetches outside the
entry-point code span remain restricted to mapped executable guest pages, and
the existing instruction-step limit still bounds execution. `RET` returns
from the shim to the calling PE code.

A self-authored PE fixture validates the full synthetic route: both named and
ordinal imports are resolved, the IAT receives the guest shim address, the PE
entry point calls through the IAT, and the guest shim returns a sentinel value
(`RAX = 42`). This proves the test interpreter's guest-call plumbing only. The
shim is not a Windows API implementation, and no real GTA VI binary, Windows
process environment, or commercial-game execution has been validated.

CI Run #538 passed host tests, iOS device/simulator Rust builds, SwiftUI Metal
Probe builds, and unsigned test-app IPA packaging. A successful CI build is
not equivalent to a physical-device run or game compatibility result.

The iOS C ABI now exposes HLE named-import registration, ordinal-import
registration, and guest-shim installation. Each installed shim is copied into
its own 4 KiB guest page, validated as executable after an RW-to-RX transition,
and limited to 512 bytes; the C ABI shim-page pool is capped at 32 entries.
The existing PE execution entry point resolves declared imports through these
registrations before entering the PE code. The C header declarations and host
tests are included. The SwiftUI screen now has an "HLE IAT Call" probe that
builds a self-authored two-import PE image, registers its named and ordinal
imports through the C ABI, installs two guest shims, and executes the entry
point through the IAT. The test expects a sentinel result (`RAX = 42`); the
shim is not an implementation of Windows Sleep.

CI Run #551 passed host tests, iOS device/simulator Rust builds, SwiftUI Metal
Probe builds, and unsigned test-app IPA packaging. The SwiftUI probe has not
yet been run on a physical iPhone; CI does not establish device runtime
behavior or GTA VI compatibility.

## Current graphics diagnostic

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


## GTA VI format research

- [GTA VI RPF9 research ledger](docs/GTA_VI_RPF9_RESEARCH.md) — public observations, unresolved field conflicts and the read-only header inspector scope.
