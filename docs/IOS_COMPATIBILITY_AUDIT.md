# VIctory → iOS ARM64 Compatibility Audit

Status: **Preliminary architecture audit and first candidate-crate source audit completed; iOS compilation experiment remains pending.**
Audit target: upstream `Marvisak/VIctory`, snapshot commit `63bcca43c6a00a758510398fa43096ce7e4f7df0` (2026-11-25)
Upstream: https://github.com/Marvisak/VIctory
Destination: iOS device ARM64
Purpose: Determine what can be reused, adapted, replaced, or is blocked.

## Snapshot and license

- Repository: `Marvisak/VIctory`
- Snapshot: `63bcca43c6a00a758510398fa43096ce7e4f7df0`
- License: **GPL-3.0-or-later**. Any code reuse must preserve license obligations; this is not a permissive dependency.
- Upstream is designed for Windows x64 and D3D12, not as a cross-platform library.
- The upstream README describes the Xbox title's x86-64 code running unchanged in-process. That execution model is not directly available to a normal iOS app.

## Verified architecture inventory

The upstream architecture document identifies these major components:

- `victory-core`: configuration, asset-policy guard, logging
- `victory-pe`: PE32+ and import-library analysis
- `victory-loader`: prepare, map, bind and start title image
- `victory-hle`: console API implementations and host pass-through policy
- `victory-gpu`: D3D12.X objects/command lists and GPU memory translated to host D3D12
- `victory-shader`: console shader containers translated to host shaders
- `victory-formats`: texture layouts/tiling/detiling, BCPack and audio codecs
- `victory-pipeline`: converters and content-addressed cache
- `victory-game`: game-specific formats, identities and hooks
- `apps/victory`: command-line frontend
- `xtask`: asset-policy checks and git hooks

The upstream Cargo workspace is Rust 2024, pins Rust 1.98.1, and currently declares Windows-related dependencies including `windows-sys`, `windows`, and `windows-core`. Its toolchain file currently targets `x86_64-pc-windows-msvc`.

## First candidate source audit: `victory-pe`

Files reviewed:
- `crates/victory-pe/Cargo.toml`
- `crates/victory-pe/src/lib.rs`
- `crates/victory-pe/src/image.rs`
- `crates/victory-pe/src/layout.rs`
- `crates/victory-pe/src/implib.rs`

### Findings

- The crate is a read-only parser for PE32+ x86-64 images and COFF import libraries.
- Direct dependencies: `object` and `thiserror`; both are workspace dependencies.
- Its source imports generic Rust APIs from `object` (PE reader, archives, COFF import objects) and does not show direct Win32 API calls in the reviewed files.
- `layout.rs` uses checked arithmetic and bounds-checked byte access for raw offsets. The tests cover edge-of-buffer reads, overflow, and hostile `e_lfanew` values.
- `image.rs` validates section raw-data bounds and extracts imports, delay imports, exports, TLS metadata, relocations/exception/load-config presence, and CodeView metadata.
- `implib.rs` parses archive members, sorts/deduplicates import records, and has synthetic fixture tests.
- The crate explicitly rejects non-AMD64 images. This is a format/target limitation, not an iOS compile blocker.
- No direct OS-specific API is visible in the reviewed crate source. **This is not yet a complete dependency audit**: `object` feature resolution, `thiserror`, build scripts, transitive dependencies, and target compilation still need verification.
- The source includes unsafe-adjacent concepts in image metadata (TLS callback addresses) but this reviewed parser only reports metadata; it does not execute callbacks or map the image.

### Candidate decision

**Classification: Strong candidate for an isolated compile experiment; not yet approved for code reuse.**

The best next experiment is a tiny IXR-owned test crate that depends on the same generic parsing dependencies and exercises read-only parsing on `aarch64-apple-ios`. This should be a clean-room test harness, not a copy of GPL code. If a real iOS SDK build is unavailable, first run a target compile check in an Apple CI environment and clearly distinguish compile-only from device execution.

## Reuse / adapt / replace / blocked matrix

| Area | Decision | Evidence / reason | IXR action |
|---|---|---|---|
| Config, logging, diagnostics concepts | **Adapt** | Mostly architecture-level functionality; platform output and app lifecycle differ | Reimplement as IXR-native core; reuse concepts, not assume code is portable |
| `victory-pe` parser | **Experiment first** | Reviewed source is read-only and generic Rust; dependencies are `object` + `thiserror`; no direct Win32 calls found in reviewed files | Build clean-room dependency/target test; only then decide code reuse/licensing |
| PE32+ format concepts/layout | **Reuse knowledge** | Published file-format structures and bounds-checked offsets | Implement independent IXR parser/tests if GPL code reuse is undesirable |
| Loader and executable mapping | **Replace / blocked** | VIctory maps and executes x86-64 title code unchanged in-process; iOS ARM64 cannot use that execution model directly, and third-party iOS apps cannot rely on unrestricted JIT | IXR needs a separate executable-format study and an AOT/translation strategy; no loader compatibility claim yet |
| HLE / Win32 host services | **Replace** | Host pass-through policy and Windows APIs are central to VIctory's Windows runtime | Build an iOS-specific service layer; do not carry Windows pass-through assumptions |
| GPU object/runtime layer | **Replace** | Upstream translates console GPU behavior to host D3D12 | IXR graphics abstraction plus Metal backend is a separate implementation |
| Shader translation | **Adapt / replace output backend** | Upstream shader pipeline emits DXIL for D3D12; DXIL is not a Metal shader backend | Investigate reusable parsing/IR only after code-level audit; implement an MSL/Metal path or another valid Metal strategy |
| Texture layouts, detiling, BCPack, audio codecs | **Potential reuse / adapt** | Format conversion and codec work can be platform-independent, but target-specific assumptions and dependencies need audit | Prioritize isolated pure-Rust modules and small compile probes |
| Content-addressed cache / pipeline conversion framework | **Adapt** | Cache and converter concepts are portable; pipeline objects and cache keys tied to D3D12/GPU drivers are not | Reuse concepts; IXR cache format and Metal pipeline cache must be separate |
| Game-specific hooks and identities | **Replace / out of scope for initial IXR foundation** | Tightly coupled to one game build and its runtime | Keep IXR test foundation independent; use self-authored fixtures |
| GPL-3.0-or-later source reuse | **Legal review required** | Upstream license is GPL-3.0-or-later | Before copying code into a distributable IXR app, decide licensing/distribution model and review obligations |

## iOS blockers and implications

1. **CPU execution:** Native ARM64 IXR code does not make an x86-64 executable ARM64. VIctory's unchanged x86-64 execution model cannot simply be carried over.
2. **JIT policy:** A normal iOS app cannot assume unrestricted dynamic code generation. Any CPU translation approach must be investigated against Apple's current platform rules and device constraints; do not treat JIT as available.
3. **Graphics:** D3D12/DXGI are unavailable on iOS. A Metal backend and a different shader translation/output strategy are substantial independent work.
4. **Memory/performance:** Upstream's latest documented Windows world workload is far beyond an iPhone 12 mini's 4 GB physical memory class. IXR must begin with small synthetic workloads and strict budgets; compatibility does not imply playable performance.
5. **Toolchain:** Upstream's pinned toolchain and Windows target do not prove iOS ARM64 compilation. A small isolated crate compile experiment is required.
6. **Licensing:** GPL-3.0-or-later obligations need to be resolved before code reuse or distributing a derivative app.

## Preliminary decisions

- **Do not fork/port VIctory wholesale.**
- **Audit and test small, isolated portable components first.**
- `victory-pe` is the first candidate because it is read-only, isolated, and has a small dependency surface.
- **IXR remains a native ARM64 research framework**, with its own loader, platform service layer, and Metal backend.
- Treat upstream as a source of technical reference and selected reusable algorithms—not a ready-made iOS runtime.
- No GTA VI compatibility, execution, or performance claim is made.

## Remaining audit checklist

- [x] Record upstream URL, snapshot commit SHA, and license.
- [x] Read upstream architecture and workspace/toolchain metadata.
- [x] Identify major platform-specific subsystems and D3D12 dependency.
- [x] Establish preliminary reuse/adapt/replace/blocked matrix.
- [x] Review first candidate crate (`victory-pe`) manifests and source files.
- [ ] Audit transitive dependencies and target-specific features.
- [ ] Audit unsafe code, build scripts, architecture-specific code, and OS API assumptions across candidate crates.
- [ ] Inspect `victory-formats` and `victory-pipeline` candidate modules.
- [ ] Check Apple's current CPU translation/JIT restrictions against a concrete proposed approach.
- [ ] Verify compilation feasibility for `aarch64-apple-ios` using an isolated portable crate.
- [ ] Run a small, reproducible compile/test experiment in CI or an Apple toolchain environment.

## Required conclusion

The preliminary audit is enough to reject a direct VIctory-to-iOS port. The `victory-pe` source review identifies a promising isolated candidate, but it is **not yet approved for code reuse**. The next technical step is dependency/target verification and a minimal iOS-target compile experiment. No iOS compatibility claims should be made before the relevant build is verified.
