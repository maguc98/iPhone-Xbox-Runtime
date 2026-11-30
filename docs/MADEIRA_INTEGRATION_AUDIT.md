# Madeira iOS Runtime — Integration Audit

**Audit date:** 2026-11-30  
**IXR base:** `phase10.19/cpu-feasibility-bench` at `d0246405aa7d53e24ff0febaa8c667133f0005d0`  
**Upstream examined:** [willfaust/Madeira](https://github.com/willfaust/Madeira), main at `fbad430410b4075192166172447c859714726de9`  
**Purpose:** decide whether IXR should build its own Windows compatibility stack or use Madeira as the technical base. This document records an architecture audit; it does not integrate Madeira code or claim GTA VI compatibility.

## Executive decision

**Use Madeira as the first A14 feasibility baseline. Do not continue expanding IXR's x86-64 interpreter as the primary game execution engine.**

Madeira already combines the difficult pieces that IXR has not implemented: an iOS-hosted FEX execution path, an ARM64EC Wine environment, a single-process wineserver arrangement, Direct3D-to-Metal paths, and JIT/memory integration. These components are tied together by Madeira-specific forks and iOS bridges, so copying only upstream FEX or Wine into IXR is not a realistic shortcut.

The first gate is not a source merge. It is to install the published Madeira release on the target iPhone 12 mini and establish whether JIT and Increased Memory Limit are both available. The published project is developed on recent Pro iPhones; the inspected public material does **not** establish a successful full Madeira run on an iPhone 12 mini/A14, and it does not establish GTA VI compatibility.

## 1. What Madeira actually contains

The upstream README describes Madeira as running unmodified Windows PC games inside one iOS app, without jailbreak. It identifies four main execution/rendering layers:

| Layer | Madeira implementation | Role |
|---|---|---|
| x86-64 execution | FEX-Emu / FEXCore | Translates guest x86 and x86-64 code to ARM64 at runtime. |
| Windows environment | Wine 11.4 built for ARM64EC | Wine's own components run natively; translated guest code enters the ARM64EC environment. 32-bit programs use WoW64. |
| D3D9/10/11 | DXMT | Implements Direct3D rendering through Metal. |
| D3D12 | Madeira's `madeira-d3d12` | Its own D3D12 runtime on Metal, converting DXIL shaders at runtime with Apple's Metal Shader Converter. |

The iOS process model is a major part of the port, not a packaging detail: iOS apps cannot start arbitrary helper programs, so Madeira runs the wineserver as a thread in the same Mach process as the app/Wine side. The source has explicit `WineServerBridge` and `WineProcessBridge` entry points for this arrangement.

Sources:
- [Madeira README / architecture](https://github.com/willfaust/Madeira)
- [FEX bridge](https://github.com/willfaust/Madeira/blob/main/app/Madeira/FEXBridge.mm)
- [Wine process bridge](https://github.com/willfaust/Madeira/blob/main/app/Madeira/WineProcessBridge.m)
- [Wine server bridge](https://github.com/willfaust/Madeira/blob/main/app/Madeira/WineServerBridge.m)

### Important implementation detail: use Madeira's forks, not arbitrary upstream checkouts

The current `.gitmodules` points to Madeira-maintained branches:

- `willfaust/FEX`, branch `ios-port-2607`
- `willfaust/wine`, branch `madeira-lgpl`
- `willfaust/dxmt`, branch `ios-port`
- `willfaust/madeira-dock`, branch `main`

The README explicitly says these are forks containing iOS work and that upstream FEX/Wine/DXMT checkouts will not build the app. The integration boundary therefore includes fork-specific patches, build scripts, ABI bridges, and the app's process model—not just three reusable library names.

Source: [Madeira .gitmodules](https://github.com/willfaust/Madeira/blob/main/.gitmodules)

## 2. iOS execution and memory gates

### JIT is required

Madeira's JIT documentation says iOS requires a debugger to be attached for executable memory. Madeira supports StikDebug and a built-in StikJIT helper. The source-level FEX bridge checks that the debugger is attached before creating its JIT pool. It asks the debugger for executable pages and creates a writable alias of those pages with `vm_remap`; FEX allocator hooks are then installed around the iOS memory model.

Built-in pairing is documented for iOS 27 and later, but still requires the documented pairing/LocalDevVPN path and a normal sideloaded installation. The JIT helper is not available in the simulator or inside LiveContainer.

Sources:
- [Madeira JIT setup](https://github.com/willfaust/Madeira/blob/main/docs/JIT.md)
- [FEXBridge.mm](https://github.com/willfaust/Madeira/blob/main/app/Madeira/FEXBridge.mm)

### Memory+ is a separate signing gate

Madeira's Settings documentation says **Memory+** reads the signed app's
`com.apple.developer.kernel.increased-memory-limit` entitlement. It is not an
in-app switch. The official v0.2.0 release notes say the release IPA already
carries its app entitlements, including Increased Memory Limit, and is meant
to be re-signed for the device by SideStore, AltStore, Sideloadly, Plume or a
similar sideloader. The release notes also say to keep app extensions when the
sideloader asks, because in-app JIT runs in one.

A green badge confirms the entitlement is present but does not guarantee that
every game will launch or that a specific amount of memory is available. Check
the badge on the actual installed copy after re-signing; do not infer it from
the IPA filename or successful app launch.

Sources:
- [Madeira library / Memory+ status](https://github.com/willfaust/Madeira/blob/main/docs/LIBRARY.md#memory-status)
- [Official v0.2.0 release notes](https://github.com/willfaust/Madeira/releases/tag/v0.2.0)

## 3. What is and is not established for A14

Confirmed from the inspected public repository:

- Madeira's README sets iOS 26 or later as its current reliable OS baseline and says development happens on recent Pro iPhones.
- Its D3D12 Metal Shader Converter canary has a documented physical-device pass on an iPhone 13 Pro (A15).
- A14 appears in some GPU feature notes and in the optional KosmicKrisp Vulkan-driver discussion. That is not evidence that the full FEX + Wine + DXMT + D3D12 stack has been validated on an iPhone 12 mini.
- I found no explicit iPhone 12 mini / `iPhone13,1` full-runtime test result in the inspected README/docs/source search.

**Conclusion:** A14 support is plausible enough to test, but remains unverified for the complete runtime. The 4 GB RAM budget of the target iPhone 12 mini makes the Memory+ result and real-device stress behaviour especially important. This is a risk assessment, not a claim that Madeira cannot run on A14.

One GPU-specific caution: the KosmicKrisp documentation says the upstream driver had no iOS support in the inspected state. Do not count the A14 mention there as proof that this optional driver is available in Madeira's shipped IPA.

Sources:
- [README requirements](https://github.com/willfaust/Madeira)
- [D3D12 canary and physical A15 result](https://github.com/willfaust/Madeira/tree/main/madeira-d3d12)
- [KosmicKrisp research notes](https://github.com/willfaust/Madeira/blob/main/docs/KOSMICKRISP.md)

## 4. Build and licensing implications

### Building the full source tree is a substantial separate task

Madeira's build guide describes a macOS/Xcode build with multiple native toolchains and separate build stages for FEX, ARM64EC Wine modules, DXMT, D3D12, and the SwiftUI app. Inputs include an LLVM-MinGW toolchain and LLVM built for iOS, in addition to component-specific dependencies.

The build guide's clean-checkout reproducibility record is dated 2026-09-16 and reports that the tested clean clone could not build from the checkout alone at that snapshot: some toolchain inputs were external, some component build steps remained unverified, and several recorded submodule commits were not available from the named remote forks at that time. Because this record predates the current main commit, it is a **build risk to re-check**, not proof that the current checkout is still broken.

For our current iPhone-only workflow, the published IPA is a much faster first validation than attempting a full local source build. Rebuilding or adapting the stack will require a Mac/Xcode-capable build environment or a correctly configured remote macOS CI pipeline.

Source: [Madeira build guide](https://github.com/willfaust/Madeira/blob/main/docs/BUILDING.md)

### Licensing must be decided before importing code

The Madeira repository identifies itself as GPL-3.0-or-later with a Madeira Converter Exception. Its README also identifies separate upstream/fork licensing for Wine, FEX, DXMT, and other components. IXR's current README says its own license selection is still pending.

Before copying or distributing combined code, IXR needs a deliberate license decision and a component-by-component notice/source-compliance review. This audit is technical research, not legal advice.

Sources:
- [Madeira README licensing section](https://github.com/willfaust/Madeira#licensing)
- [Madeira license exception](https://github.com/willfaust/Madeira/blob/main/LICENSE-EXCEPTION.md)
- [IXR README](https://github.com/maguc98/iPhone-Xbox-Runtime/blob/phase10.19/cpu-feasibility-bench/README.md)

## 5. Mapping against the current IXR project

| Existing IXR work | Current scope | Relationship to Madeira |
|---|---|---|
| `ixr-cpu` | Bounded partial x86-64 interpreter and synthetic benchmarks | Keep as a test/reference tool. It is not a substitute for FEX's dynamic translator and should not remain the main game execution plan. |
| `ixr-memory` | Guest memory budgets and allocation accounting | Keep useful diagnostics, but do not assume its allocator can replace FEX's JIT/memory hooks or Wine's address-space requirements. |
| `ixr-ffi` + SwiftUI probe | Runtime lifecycle and test bridge | Could inform an app-side integration boundary, but Madeira's process/lifecycle architecture must be respected. |
| `ixr-graphics` + Metal probe | Native Metal test renderer and readback diagnostics | Useful for independent Metal validation; it is not a D3D9/11/12 compatibility layer. |
| PE32+ / HLE probes | Self-authored PE fixtures and a small Windows API baseline | Much narrower than Wine. Replacing this with a real Wine environment is more practical than extending stubs toward a complete Windows process environment. |
| IXRP / RPF9 research | IXR test-package reads and conservative RPF9 header/signature inspection | Does not parse GTA VI archives or provide the Windows game folder. Do not let this block the compatibility-runtime experiment. |

IXR's current README itself says it does not run GTA VI, contain game assets, or claim compatibility with a commercial game. The current code is therefore a foundation for experiments, not a partially working Windows game runtime.

## 6. Recommended integration strategy

### Gate 0 — test the released Madeira app on the target phone first

Use the official [Madeira v0.2.0 release](https://github.com/willfaust/Madeira/releases/tag/v0.2.0) as the first A14 compatibility experiment. The release page provides `Madeira-0.2.0.ipa` (about 186 MB), ad-hoc signed and carrying the app's entitlements including Increased Memory Limit. Re-sign it with a supported sideloader and keep app extensions if prompted. In-app pairing and the Madeira JIT shortcut require iOS 27; iOS 26 is the release's minimum OS. This release is older than the inspected main-branch head and the release notes say 40 commits have landed on main since v0.2.0, so record its exact version/build when testing.

On the iPhone 12 mini, record:

1. iOS version and device identifier.
2. Whether the app installs and opens under the chosen sideload/signing method.
3. Whether **JIT** is green after the debugger is actually attached.
4. Whether **Memory+** is green on that exact signed installation.
5. Whether a known small x86-64 Windows test program/game reaches its main screen, renders, accepts input, and exits cleanly.
6. Peak memory/termination behaviour, thermal state, battery change, and any crash/log output.

Do not start with GTA VI. First prove the runtime path on a small known workload. A successful app launch alone does not prove JIT, Memory+, x86-64 execution, or Direct3D rendering.

### Gate 1 — choose the codebase boundary based on the A14 result

If Madeira passes Gate 0, the recommended route is to use the Madeira app/runtime as the integration base (or maintain a clear downstream Madeira fork), then selectively bring IXR diagnostics and UI into that one-process app. Do not try to launch Madeira as a helper app or separate process from IXR; the runtime depends on its single-process iOS arrangement.

If Madeira fails Gate 0, classify the failure first: signing/JIT, Memory+ entitlement, CPU translation, Wine startup, or graphics backend. Only then decide whether to patch Madeira's relevant bridge or investigate an alternative.

### Gate 2 — prove the stack incrementally

Use self-authored and legally obtained test programs in this order:

1. FEX translation of a trivial x86-64 program.
2. Wine process startup and a small Windows API test.
3. DXMT D3D11 sample and pixel readback.
4. Madeira D3D12 sample and pixel readback.
5. A legally obtained Windows game that the runtime already supports.
6. Only then investigate the target GTA VI PC build and its specific imports, services, shader requirements, and memory use.

## 7. Immediate next action

**Do not add more CPU interpreter instructions to IXR.** Keep the successful A14 CPU benchmark as a baseline, then install and test the official Madeira release on the iPhone 12 mini. The result of the JIT + Memory+ gate decides whether we proceed by adapting Madeira or by diagnosing an A14 blocker.

No code from Madeira has been copied into IXR in this audit commit.
