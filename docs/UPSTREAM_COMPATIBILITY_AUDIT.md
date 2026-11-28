# IXR Upstream Compatibility Audit — source-level findings

Date: 2026-11-28  
Audited upstream: [Marvisak/VIctory](https://github.com/Marvisak/VIctory), `main` (tree `63bcca43c6a00a758510398fa43096ce7e4f7df0`)  
IXR target: iPhone 12 mini / A14 / iOS / ARM64 / Metal

## Purpose and current truth

IXR investigates whether an Xbox Series compatibility runtime can be adapted into an iOS app and, eventually, run a legally obtained game copy supplied by the user. This repository does not distribute proprietary game code, binaries, keys, or assets.

The upstream is a Windows x64 runtime. The current IXR workspace is a research scaffold plus isolated prototypes; it is **not** a GTA VI-compatible runtime, cannot load the upstream title, and does not produce a playable build or IPA.

## What VIctory actually does

The upstream README and architecture document describe Xbox Series title code running unchanged as native x86-64 code in a Windows process. Its loader maps the PE image as a Windows module, while the HLE layer implements console imports and passes permitted calls to Windows. The console GPU command model is implemented over host Direct3D 12, and the Xbox shader translator emits DXIL for that host backend.

Upstream's stated requirements include Windows 10/11 x64, an AVX2 CPU, a D3D12 GPU, Shader Model 6.6, and mesh shaders for the world renderer. Its README reports one tested world run using about 33 GB of Windows commit and about 10 GB of video memory, with roughly one second per frame in that tested setup. These are upstream-reported measurements, not a universal benchmark.

## Crate-by-crate source audit

The manifests and representative implementation entry points were inspected. This is a source-level portability assessment, not yet a successful iOS build of upstream crates.

| Upstream crate | What the source shows | iOS decision |
|---|---|---|
| `victory-pe` | Read-only PE32+ parser built on `object` and `thiserror`; explicitly rejects images whose machine is not AMD64. | Parsing logic is conceptually portable, but it only describes the x86-64 guest. IXR now has an independent, deliberately small PE header inspector; do not copy this GPL crate without a license decision. |
| `victory-loader` | `prepare` is byte manipulation, but the actual mapping path is under `cfg(windows)` and calls Windows loader APIs such as `LoadLibraryExW`, changes memory protection, and relies on Windows TLS/thread behavior. Its documented execution model is native x86-64. | The Windows loader cannot be used on iOS. A new guest-memory mapper, import/HLE layer, exception model, TLS model, and—most importantly—x86-64-to-ARM64 execution engine would be required. |
| `victory-formats` | Byte-oriented texture-layout, BCPack and XMA code. Its manifest has no external runtime dependencies. The texture source documents AMD AddrLib lineage and carries an MIT notice for that material. | Strongest isolated data-processing candidate, subject to format tests, attribution and GPL review. It does not provide the full game resource pipeline by itself. |
| `victory-pipeline` | Deterministic converter interface and BLAKE3 content-addressed disk cache; uses filesystem paths and `victory-core`. | The conversion model is portable in principle. Cache paths, atomic publication and storage policy must be adapted to the iOS app sandbox. |
| `victory-shader` | DXBC/DXIL parsing, GFX10 decoding and an intermediate representation are separated from a Windows-only host validation module. The host emitter/validator uses D3D12 and validates Shader Model 6.6 output. | Parser/IR portions are possible candidates for isolated ARM64 compilation. DXIL is not a Metal shader; IXR needs a distinct Metal code generator and semantic validation path. |
| `victory-gpu` | Console GPU object/command semantics sit beside Windows-gated host modules and Windows/D3D12 dependencies. | Do not attempt a mechanical port. Keep only well-isolated console semantics if useful; implement a Metal backend and capability mapping from scratch. |
| `victory-hle` | HLE modules use Windows system APIs, COM, D3D12, Windows files, input and audio services. | New iOS-facing HLE/platform services are required. The Windows host pass-through policy is not portable. |
| `victory-game` | Game-build-specific formats, identities and handling. | Keep the IXR boundary clean: no proprietary game assets, executables, keys or extracted content in this repository or CI. Any lawful user-supplied content remains outside the source repository. |
| `apps/victory` | Windows CLI front end and host workflow. | Replace with a native iOS app shell and Swift/Rust bridge; do not port the Windows CLI as the app. |

### License and code provenance

GitHub reports the upstream repository license as GPL-3.0, and the upstream workspace declares `GPL-3.0-or-later`. IXR currently declares `UNLICENSED`. Therefore **no VIctory implementation code has been copied into IXR**. Before any code reuse, decide the intended IXR license and distribution model and review GPL-3.0-or-later obligations. Preserve separate third-party notices such as the MIT notice documented in the upstream texture-layout source.

## iOS-specific blockers

| Area | Evidence / requirement | Status |
|---|---|---|
| CPU execution | The guest is AMD64 and upstream executes it natively. A14 is ARM64. | **Critical / unresolved.** Needs a lawful x86-64-to-AArch64 translator or interpreter plus Windows x64 ABI, exceptions, TLS, unwind, imports and guest-memory semantics. There is no such engine in the inspected VIctory loader. |
| JIT memory and signing | Apple documents `MAP_JIT` and the `com.apple.security.cs.allow-jit` entitlement for hardened-runtime JIT use. | **Unverified for this iOS signing/distribution path.** Do not assume a normal iOS provisioning profile or SideStore-signed IPA can obtain the needed permission. Test only through supported signing/entitlement mechanisms. |
| App distribution | Apple's App Review Guideline 2.5.2 restricts downloading, installing or executing code that adds or changes app functionality. | App Store distribution compatibility needs a separate policy review. This audit does not claim that a game runtime is App Store approvable. |
| Windows APIs | Windows module loader, DLL import binding, COM, Win32 threads, file and audio/input services. | **Large rewrite.** UIKit/SwiftUI lifecycle, iOS file sandbox, audio session, touch/controller input and app suspend/resume need native adapters. |
| Graphics | Host D3D12 pipeline, DXIL and desktop GPU features. | **Critical / unresolved.** Metal backend, shader translation, resource binding, barriers, indirect draws, compute, mesh/task equivalents and feature fallbacks are substantial work. |
| Memory/thermal | Upstream's README reports ~33 GB commit and ~10 GB VRAM in one tested world run. iPhone 12 mini has 4 GB physical memory shared with iOS and other processes. | **Extreme risk.** The desktop implementation's current memory profile cannot be carried over. Aggressive streaming, reduced content/resolution and sustained thermal tests would be required even after CPU/GPU feasibility. |
| Resource formats | Upstream format readers and converter pipeline are more relevant than IXR's custom package. | Candidate for selective independent validation; current `IXRP` prototype is not an upstream archive adapter and does not establish title compatibility. |

## IXR work added from this audit

- Added `crates/ixr-image`, a small, independent, `#![forbid(unsafe_code)]` PE32+ header inspector.
- It reads only DOS/COFF/PE32+ header fields, identifies AMD64, ARM64, x86 and unknown machine values, and marks AMD64 as requiring an x86-64 translation strategy on an ARM64 iOS host.
- Tests use synthetic byte arrays authored in IXR. The crate does not load or execute a PE image and does not contain upstream VIctory code.
- The existing CI already runs host workspace tests and `cargo check` for iOS ARM64 and iOS Simulator. A successful run will verify this small parser compiles for those targets; it is not an upstream port or device test.

## Strategy / gate decision

Do not port the upstream repository wholesale, and do not let the custom `IXRP` resource format become the main milestone before execution feasibility is known.

1. Keep auditing and build only independent, testable IXR components.
2. First gate: prove an x86-64 guest instruction execution path on ARM64 using a self-authored toy fixture, with no game input. Include the Windows x64 ABI and iOS executable-memory/signing constraints in the gate.
3. Second gate: prove one minimal graphics workload can be represented and rendered through Metal, then establish which upstream shader semantics can be translated.
4. Only after both gates pass, prioritize game-format ingestion, file-backed streaming, decompression and memory-pressure policy.
5. If either gate fails under supported iOS constraints or the A14 memory/thermal budget, stop and reassess rather than claiming that more resource code makes the game runnable.

## Next concrete milestone

**M1: ARM64 guest-execution feasibility spike**
- [ ] Select and audit candidate x86-64 decoder/translator projects and licenses.
- [ ] Decide whether the first prototype is an interpreter or block translator; record required ISA subsets.
- [ ] Build a self-authored x86-64 toy program and compare its results with a native reference.
- [ ] Determine whether generated ARM64 code can be executed under the intended iOS signing path, without bypassing platform security.
- [ ] Measure instruction coverage, correctness, JIT/interpreter overhead, memory use and thermal behavior before integrating with the loader.

## References

- Upstream repository and license: https://github.com/Marvisak/VIctory
- Upstream architecture: https://github.com/Marvisak/VIctory/blob/main/docs/architecture.md
- Upstream workspace manifest: https://github.com/Marvisak/VIctory/blob/main/Cargo.toml
- Apple JIT entitlement documentation: https://developer.apple.com/documentation/BundleResources/Entitlements/com.apple.security.cs.allow-jit
- Apple App Review Guidelines, section 2.5.2: https://developer.apple.com/app-store/review/guidelines/
