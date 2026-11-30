# IXR iOS Portability Replan (Phase 10.18)

Date: 2026-11-30

## Decision

**IXR remains an iOS-native project. PC compatibility projects are references, not target platforms.** Do not port VIctory-reloaded wholesale, and do not continue adding isolated Windows APIs without a target executable-loading milestone.

The immediate goal is to establish a technically credible iOS execution path, then validate it with self-authored x86-64 test programs and resource/shader fixtures. GTA VI compatibility remains a long-term research goal, not a current capability.

## Verified repository state

- IXR's default `main` currently presents itself as Phase 0 research scaffolding. The public main branch is not the same as the stacked Phase 10 branches.
- PR #7 (bounded file-backed RPF9 reader), #8 (bounded RPF9 signature inventory), #9 (command-line/environment HLE APIs), and #10 (module resolution/GetProcAddress) are open Draft PRs, not merged into main.
- PR #10's description reports CI #630 passing (57 host tests, iOS ARM64, simulator ARM64/x86_64, SwiftUI device/simulator build, unsigned IPA package). This is a PR author-reported workflow status and is not a fresh physical-device validation.
- The latest stacked branch reviewed for this replan is `phase10.17/module-resolution-apis`, commit `e47a2cf395fc1a5705b1f0583cd5bb834a1461ff`.

## PC reference projects: what is and is not reusable

### VIctory / VIctory-reloaded

The PC architecture executes the Xbox x86-64 title code natively in a Windows x64 process, maps PE images using Windows loader behavior, routes Xbox imports through HLE, maps the console GPU model to host Direct3D 12, and emits DXIL for that host.

VIctory-reloaded is highly Windows/D3D12/NVIDIA-oriented. Its own documented requirements include Windows x64, AVX2, D3D12, Shader Model 6.6, and mesh shaders. The performance numbers in its README are measured on desktop GPUs and are not portable to A14.

**Not portable as-is:** native x86-64 execution, Windows PE mapping, Windows pass-through HLE, D3D12 backend, DXIL output, Windows filesystem/COM/input/audio integration, and the desktop memory/GPU budget.

**Potentially useful design references:** modular crate boundaries; loader diagnostics/census before execution; HLE registry and import-resolution policy; deterministic resource conversion and content-addressed caching; bounded parsing; shader IR separation from host output; detailed GPU-copy and frame-time instrumentation; texture-layout/detiling and codec algorithms after license and portability review.

### License / provenance

The reference workspace declares GPL-3.0-or-later. No upstream code is copied in this replan. Architecture ideas may be studied; any source reuse requires a deliberate IXR license/distribution decision, code-provenance record, and review of GPL and third-party notices.

## IXR current implementation assessment

| Area | Current state | Decision |
|---|---|---|
| Native iOS ARM64 shell/build | CI builds a SwiftUI app and unsigned IPA | Keep; it is a test harness, not game runtime |
| PE image recognition | Narrow PE header inspection | Keep, expand only for a loader milestone |
| CPU | Safe Rust interpreter experiment using iced-x86; partial GPR/control flow/SSE2; no AVX/AVX2; no complete ABI/runtime | Keep as feasibility probe, but stop expanding instruction-by-instruction without a measured plan |
| CPU translation/JIT | No x86-64-to-ARM64 translator; executable-memory/signing feasibility not proven | **Critical go/no-go gate** |
| Windows/Xbox HLE | Small set of Windows-style APIs, partial module resolution; not Xbox system services | Replace roadmap with import census and prioritized HLE compatibility layer |
| Memory | Guest address space, budget and limited VM APIs | Keep; test real device pressure, allocation/release and mapping semantics |
| Resource pipeline | IXRP research format, streaming/cache/decompression prototypes; RPF9 header/read/scanner experiments do not parse actual GTA archives | Keep IXRP only for harness testing; do not treat it as game-format support |
| Graphics | Native Metal probe and self-authored upload/readback tests; no D3D12.X translation or Xbox shader conversion | **Critical graphics feasibility gate** |
| Shader | No Xbox shader-to-MSL compiler | Research semantic IR and build a self-authored shader prototype first |
| Physical-device testing | Some prior physical Metal resource test reported; current game-runtime execution is not validated | Require reproducible device tests and performance/thermal measurements |

## Proposed iOS-first milestones

### Gate A — Execution strategy (next)

1. Define the minimum Xbox guest ISA/ABI requirements from publicly documented upstream structure and self-authored fixtures.
2. Compare three approaches: interpreter, block translator, and native-code recompiler. No implementation commitment before correctness, legal/signing, memory and thermal constraints are measured.
3. Build a small self-authored x86-64 benchmark corpus that exercises integer, control-flow, SSE2, memory, indirect calls and Windows x64 call-frame behavior.
4. Test on an actual A14 device and report throughput, memory, thermal and battery impact.
5. Make a written go/no-go. If the interpreter is too slow and JIT/code-generation signing constraints are not viable, stop investing in a full CPU engine and reassess the project path.

### Gate B — Loader and HLE

1. Separate PE parsing, guest mapping, import binding, TLS, exceptions/unwind, thread creation and HLE into explicit testable interfaces.
2. Use import-census output to prioritize missing APIs, instead of implementing API names speculatively.
3. Add an end-to-end self-authored PE fixture for map -> imports -> entry -> API call -> return.
4. Treat Xbox APIs and Windows APIs as separate compatibility surfaces; a small Kernel32 subset is not Xbox HLE.

### Gate C — Resource pipeline

1. Keep all data-processing APIs bounded and stream-based.
2. Investigate portable format routines as isolated candidates, but compile/test them independently and review GPL/third-party attribution before reuse.
3. Use user-owned test samples only outside the repository and CI; synthetic fixtures remain the default.
4. No claims of RPF9 TOC parsing, encrypted-entry decoding, or game-resource support until a reproducible format test exists.

### Gate D — Metal / graphics

1. Map Xbox GPU concepts to a backend-neutral IXR GPU model.
2. Build a self-authored Metal test for resource creation, descriptors, command submission, fences/synchronization, copy and shader execution.
3. Prototype a tiny shader translation path from a deliberately limited self-authored IR to MSL; compare semantics and output on device.
4. Add frame-time, GPU-time, copy bandwidth, memory and thermal telemetry.
5. Only then scope D3D12.X/Xbox shader compatibility. A PC DXIL emitter cannot be reused as a Metal backend.

### Gate E — Device constraints

- Target device: iPhone 12 mini / A14 / 4 GB RAM.
- Resource and cache limits must be configurable and conservative; all allocations are budget-first and evictable where possible.
- Measure sustained performance after thermal stabilization, not only short smoke tests.
- A native ARM64 build is not evidence that x86-64 game code can execute.

## Stop doing

- Do not count CI compilation or IPA packaging as gameplay progress.
- Do not add APIs one at a time without an import-census or end-to-end milestone.
- Do not claim an RPF9 parser from magic scanning or raw range reads.
- Do not mechanically port Windows/D3D12 modules to iOS.
- Do not copy GPL source before the license and provenance decision.

## Immediate next task

**Gate A: CPU execution feasibility benchmark and architecture decision.** Build a reproducible test corpus and compare the existing interpreter's performance/correctness on iPhone 12 mini. Audit whether a translation/JIT path is practical for the actual signing/install environment. This is the highest-risk dependency for all later loader and game-runtime work.

## Honest status

This replan does not increase GTA VI compatibility. It records an architecture decision and prioritizes a measurable feasibility gate. IXR still cannot load or run GTA VI.
