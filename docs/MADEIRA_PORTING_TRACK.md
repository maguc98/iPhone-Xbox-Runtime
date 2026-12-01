# Madeira-Based Porting Track

**Status:** Active porting track, source integration not yet compiled.
**Target device:** iPhone 12 mini / A14, iOS 27.3, 4 GB physical RAM.
**Reference runtime:** Madeira, using its iOS-specific forks and bridge architecture.
**Goal:** Replace IXR's bounded interpreter as the game-execution path with a proven x86-64 Windows runtime stack, while retaining IXR's native iOS diagnostics, device telemetry, and bounded resource/Metal research.

## Decision

Proceed with a Madeira-based integration track. Do not treat IXR's current synthetic x86 interpreter, PE entrypoint fixture, or IXRP resource format as a GTA VI runtime. They remain diagnostics/research tools and are not the main execution engine.

The user's A14 Madeira screenshot establishes:
- Madeira installs and launches on the target.
- Its JIT status indicator is green.
- Memory+ is red because the signed copy lacks the Increased Memory Limit entitlement.
- This is a status check, not yet proof that a Windows guest program executes successfully on A14.

## Integration strategy

Use Madeira's architecture and its maintained iOS forks rather than independently assembling upstream FEX/Wine/DXMT. Initially keep the Madeira app/runtime build as the working reference; IXR should integrate incrementally and preserve a fallback diagnostic build.

### Component map

| Component | Madeira source boundary | IXR role | Integration state |
|---|---|---|---|
| FEX/FEXCore | Madeira FEX fork + iOS FEX bridge | x86/x86-64 guest execution; JIT pool | Not integrated |
| Wine ARM64EC | Madeira Wine fork + WineProcessBridge/WineServerBridge | Windows API/ABI and single-process server | Not integrated |
| DXMT | Madeira DXMT fork | D3D9/10/11-to-Metal | Not integrated |
| madeira-d3d12 | Native Madeira D3D12 implementation | D3D12-to-Metal/DXIL path | Not integrated |
| JIT helper | StikDebug/StikJIT bridge | JIT attach/permissions | Device status green; execution test pending |
| Memory+ | Increased-memory entitlement on signed app | Larger process limit where entitlement applies | Not enabled in current signed copy |
| IXR diagnostics | SwiftUI + Rust FFI | Device snapshot, memory/thermal reports, stress tests | Existing IXR feature |
| IXR resource research | IXRP/IXCT synthetic package format | Diagnostics and future bounded streaming research | Not a GTA archive adapter |

## Planned implementation phases

### M0 — Freeze baseline and establish integration branch (this change)
- Keep phase10.21 A14 diagnostics as parent baseline.
- Create a dedicated Madeira porting branch and record exact upstream references.
- Separate the diagnostic probe from the future integrated runtime product.
- Treat all existing synthetic probes as tests only.

### M1 — Source inventory and build reproducibility
- Record Madeira repository revision and each submodule/fork revision.
- Validate submodule URLs and licenses/notice files.
- Map build products, external toolchain inputs, generated headers, and Xcode targets.
- Determine a reproducible macOS CI strategy; current iPhone-only developer workflow cannot build FEX/Wine/DXMT locally.
- Do not mark the runtime as integrated until a CI build of the actual component artifacts succeeds.

### M2 — Runtime bridge contract
- Define IXR lifecycle, logging, device capability, memory-pressure, and diagnostic interfaces around the Madeira runtime.
- Keep FEX, Wine, DXMT and D3D12 component-specific APIs behind a port adapter.
- The first implementation should reuse Madeira's existing bridge boundaries; do not invent a new FEX/Wine ABI without necessity.
- Runtime launch must be foreground-owned and single-process compatible with iOS.

### M3 — Minimal guest execution
- Bring up the integrated runtime on target.
- Run a small, self-authored x86-64 Windows PE test program.
- Capture guest exit code, translation/JIT status, logs, memory, thermal state, and clean shutdown.
- This gate must pass on A14 before game-specific work.

### M4 — Windows API and graphics smoke tests
- Verify Wine initialization and selected APIs using self-authored tests.
- Verify a minimal D3D11 path through DXMT to Metal.
- Verify a minimal D3D12 path through madeira-d3d12 only if build/runtime resources permit.
- Report unsupported APIs/features instead of silently claiming compatibility.

### M5 — Game-specific feasibility
- Review legal access to game files and prerequisites.
- Establish game-version/launcher/DRM dependencies, CPU ISA requirements, graphics requirements, memory and storage needs.
- Implement only documented and reproducible compatibility fixes.
- GTA VI launch is a separate, high-risk gate and has no promised date.

## Required proof for progress claims

- **Source integrated:** code/submodules and bridge are committed, with source revision recorded.
- **Build integrated:** CI builds the actual FEX/Wine/graphics/runtime outputs for the intended iOS target.
- **Device integrated:** resulting build installs and launches on A14.
- **Guest execution:** self-authored PE test runs and returns expected output/exit status.
- **Graphics:** test program submits real D3D calls and produces verified output through the translation layer.
- **Game launch:** GTA VI launch attempt is separately logged; no synthetic fixture counts as game execution.

## A14 risk notes

- JIT status is green in the user's Madeira screenshot; functional guest execution remains untested.
- Memory+ is currently unavailable in the installed signed copy. Investigate signer/entitlement support separately; do not assume it is necessary for the first minimal test.
- Physical memory is 4 GB. Increased-memory entitlement changes process limits where supported, not physical RAM capacity.
- A14 full-runtime compatibility is not established by results from newer Pro devices.

## Licensing and source handling

Madeira is GPL-3.0-or-later with a Converter Exception, and its component forks have their own notices/terms. Before copying or distributing combined code, IXR must choose a compatible license and retain required notices/source obligations. The first integration should prefer explicit fork/submodule references and upstream notices over copying source files without provenance.

## Immediate next tasks

1. Add a machine-readable source manifest for Madeira and fork revisions once exact commits are fetched.
2. Create the integration build workflow on macOS runners, first validating submodule checkout and source inventory, then staged component builds.
3. Add a Runtime integration status screen/diagnostic output that distinguishes JIT-ready from guest-execution-ready.
4. Start with the minimal self-authored PE execution gate, not GTA VI assets or launcher.
