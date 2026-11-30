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

## Experimental PE32+ and HLE probe

The Runtime can map an AMD64 PE32+ image, resolve named and ordinal imports
through a bounded HLE registry, populate the guest IAT with executable shim
addresses, and dispatch x86-64 indirect calls through registered host handlers.
The current end-to-end tests use self-authored PE fixtures only.

A deliberately small deterministic `kernel32.dll` baseline is available:
- `GetCurrentProcessId` and `GetCurrentThreadId` return virtual IDs (1).
- `GetCurrentProcess` and `GetCurrentThread` return the Windows pseudo-handles (-1 and -2).
- `IsDebuggerPresent` returns FALSE.
- `GetCurrentProcessorNumber` returns virtual processor 0.
- `VirtualAlloc`, `VirtualFree`, and `VirtualProtect` manage budget-reserved guest regions.

The virtual-memory API subset supports only `MEM_RESERVE | MEM_COMMIT` and
`MEM_RELEASE` with a zero size. It rounds allocations to guest pages, tracks
regions owned by the virtual process, writes the previous protection returned
by `VirtualProtect`, and rejects writable-plus-executable page permissions.
Supported page protections are `PAGE_NOACCESS`, `PAGE_READONLY`,
`PAGE_READWRITE`, `PAGE_EXECUTE`, and `PAGE_EXECUTE_READ`; modifier flags
and `PAGE_EXECUTE_READWRITE` are not implemented.

The kernel32 baseline additionally models `GetSystemInfo` and
`GetNativeSystemInfo` for a fixed virtual AMD64 machine (one virtual processor,
4 KiB pages and 64 KiB allocation granularity), plus one virtual thread's
`GetLastError`/`SetLastError` state. These values describe the guest model,
not the iOS host.

The same baseline also exposes GetCommandLineW, GetEnvironmentStringsW, FreeEnvironmentStringsW, and GetEnvironmentVariableW. It provides a deterministic virtual command line and a small fixed guest environment (SystemRoot, PATH, TEMP, TMP, and COMSPEC). Returned wide strings and environment blocks are stored in guest-owned pages; environment blocks must be released with FreeEnvironmentStringsW, and VirtualFree cannot release these process-owned pointers. This is a narrow startup-API subset, not a PEB/TEB implementation or a general Windows process-creation environment.

The kernel32 shim set also models `GetModuleHandleW`, `GetModuleFileNameW`, and `GetProcAddress` for only two virtual modules: the main PE image and a synthetic `kernel32.dll` handle. `GetProcAddress` returns addresses for named exports already present in the Runtime HLE shim table. DLL loading, arbitrary module enumeration, forwarded exports, and ordinal exports are not implemented; this is not a PE loader or PEB/TEB module list.

The identity handlers model only one virtual process, its initial thread, and
one virtual processor. They are not backed by host process/thread handles and
do not provide process creation, thread scheduling, TLS, or debugger services.
The Runtime still lacks a broad Windows API surface such as file I/O, registry,
synchronization, and the NT process environment. Unregistered imports fail
explicitly rather than being silently stubbed. This prototype does not
establish compatibility with GTA VI or any other commercial executable.

## Current graphics diagnostic

The iOS-only MetalBackend can render the self-authored
crates/ixr-graphics/shaders/test_triangle.metal into an offscreen BGRA8 target.
It can upload tightly packed BGRA8 pixels, read pixels back to CPU memory, and
run validate_test_triangle to compare a center pixel with the cleared corner.
The readback path is capped at 16 MiB. The GPU command buffer is completed
before the renderer reads its output. This is not an on-screen demo and is not
considered device-validated until executed on Apple GPU hardware.

## CPU interpreter feasibility benchmark

The iOS Metal Probe app includes a deterministic CPU benchmark that exercises six
self-authored x86-64 workloads: integer arithmetic, branches, bounded guest
memory, CALL/RET, SSE2 PXOR, and a mixed workload. Each fixture is checked
against a golden result before timing; the report includes five samples and
median/min/max guest instructions per second.

Benchmark v4 reports two distinct measurement scopes:

- `fresh_state_end_to_end`: creates a fresh bounded guest CPU state for every
  invocation, so the rate includes state allocation and initialization.
- `persistent_state_execute_only`: retains one guest state per fixture and
  resets the inputs needed for each invocation, helping isolate repeated
  interpreter execution from state-creation overhead.

The iOS report records the hardware identifier, iOS version, app version/build,
UTC timestamp, Low Power Mode, thermal state, and battery before/after. It can
be shared from the app for later analysis. A captured v3 run passed on an
iPhone 12 mini (A14); the v4 persistent-state comparison still requires a new
device build and a fresh on-device run.

The current CPU is a partial instruction interpreter: it fetches and decodes
guest instructions during execution. These synthetic throughput figures are
not native x86 execution, do not predict game frame rate, and do not establish
compatibility with GTA VI or any commercial executable. The persistent-state
scope is a more focused interpreter measurement, not a complete game workload.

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


## RPF9 read-only archive path

The loader and Runtime can open a local RPF9 file in read-only mode. Opening
validates only the 64-byte fixed header; the rest of the file remains
file-backed instead of being copied into memory. Runtime accounts for the
retained header against its shared memory budget and supports caller-buffered,
bounds-checked reads from the opaque post-header range.

This path deliberately does not infer TOC or payload boundaries from disputed
header fields. It does not enumerate entries, decrypt the TOC, recover keys,
walk nested archives, or decode GTA VI resources. A permitted real archive or
reproducible public fixture is still required before semantic parsing can be
validated.


## RPF9 signature inventory

The loader crate includes an opt-in, bounded scanner for the opaque range after
the 64-byte header. It reports candidate offsets for nested RPF9 magic bytes
and structurally valid two-byte zlib headers. Reads are chunked, use a
caller-supplied range callback, and are capped by a byte budget, chunk-size
limit and candidate limit.

These are triage hints only: an RPF9 magic hit does not prove a nested archive
boundary, and a CMF/FLG match does not prove a complete or decompressible zlib
stream. The scanner does not identify TOC entries, infer payload boundaries,
decrypt, or decode resources. The Runtime C ABI exposes candidate records,
and the iOS probe displays their offsets and heuristic type labels.

## GTA VI format research

- [GTA VI RPF9 research ledger](docs/GTA_VI_RPF9_RESEARCH.md) — public observations, unresolved field conflicts and the read-only header inspector scope.
