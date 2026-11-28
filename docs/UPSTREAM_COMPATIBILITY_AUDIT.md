# IXR Upstream Compatibility Audit — initial

Date: 2026-11-28  
Audited upstream: [Marvisak/VIctory](https://github.com/Marvisak/VIctory) main branch  
IXR target: iPhone 12 mini / A14 / iOS / ARM64 / Metal

## Purpose

IXR's goal is to investigate whether the upstream Xbox Series runtime/compatibility project can be adapted into a native iOS app and eventually run a legally obtained game copy supplied by the user. This repository does not distribute proprietary game code, binaries, keys, or assets. The current IXR CI is a Rust scaffold only; it is not game-compatible.

## What upstream actually does

The upstream README and architecture document describe an Xbox Series title executable running unchanged as x86-64 code inside a Windows process. VIctory supplies console runtime services, PE loader support, file/resource handling, Xbox GPU abstractions, shader translation, and maps the graphics work to host Direct3D 12. Its stated host requirements include Windows x64, AVX2, D3D12 and Shader Model 6.6 (plus mesh shaders for the world renderer).

Architecture layers seen in upstream:
- victory-pe / victory-loader: PE image analysis and title loading/mapping.
- victory-hle: Xbox system/runtime API implementations and host pass-through policy.
- victory-gpu: console GPU object/command behavior mapped to host D3D12.
- victory-shader: console shader translation to host shader representation (DXIL in upstream).
- victory-formats / victory-pipeline: texture/data formats, decoders, conversion/cache pipeline.
- victory-game: title-specific handling.
- apps/victory: host CLI.

## iOS gap assessment

| Area | Upstream dependency/assumption | iOS reality | Assessment |
|---|---|---|---|
| CPU execution | Xbox title code is x86-64 and runs unchanged in Windows process | iPhone is ARM64; iOS does not execute x86-64 Windows code natively | Major blocker; requires a lawful, technically viable CPU translation/runtime strategy or a different recompilation approach |
| Host APIs | Windows DLL/API behavior and host pass-through | iOS APIs differ; no Windows host APIs | Large HLE/platform layer rewrite |
| Graphics | D3D12 host backend, DXIL pipeline | Metal; DXIL cannot be used directly as a native Metal shader | Major renderer and shader backend work |
| GPU capabilities | Desktop D3D12 / Shader Model 6.6 and mesh shaders | Apple GPU feature set differs by device/iOS; capability gaps must be measured | Needs capability mapping and renderer redesign |
| Memory | Upstream reports desktop run uses tens of GB commit and ~10 GB VRAM in its test setup | iPhone 12 mini has 4 GB physical RAM shared across system/app; tight app headroom | Extreme scope/performance/memory risk; must profile early |
| Resource data | Upstream conversion/cache and file streaming | Can potentially reuse format readers/decoders if portable and dependency/license checks pass | Candidate for reuse after crate-by-crate audit; current IXR package reader is not an upstream adapter |
| Toolchain/build | Windows/MSVC + Rust | iOS Rust target is available, but Apple app linking/signing requires Apple toolchain workflow | CI compile checks alone are not a device app build |
| App lifecycle/input/audio | Windows window/input/audio host | UIKit/SwiftUI lifecycle, touch, audio session, suspend/resume | New iOS platform layer required |

## Strategy decision (initial)

Do not attempt to port the entire upstream repository in one pass. Do not assume the IXR resource package prototype solves the upstream game's resource pipeline.

1. Keep the current IXR scaffold as a research branch/base, not a claimed compatibility runtime.
2. Audit upstream crates one at a time for portability, target-specific dependencies, unsafe code, license compatibility, and API coupling.
3. Prioritize a **CPU/runtime feasibility spike** and **Metal shader/backend feasibility spike** before growing the custom resource package.
4. Use self-authored toy executable/data fixtures and generic API probes for CI. Do not put proprietary game files into GitHub Actions.
5. If the CPU execution and GPU translation path cannot meet device constraints, stop and reassess architecture rather than layering more scaffolding on top.

## Next concrete milestone

**M0: Feasibility matrix and build proof**
- [ ] Enumerate upstream workspace crates and dependency graph.
- [ ] Identify portable crates that can compile for iOS ARM64 without Windows-only dependencies.
- [ ] Confirm licensing/attribution obligations before reuse.
- [ ] Build a minimal iOS ARM64 library target from one candidate portable crate in CI.
- [ ] Record CPU translation and Metal backend options and blockers; no proprietary inputs.
- [ ] Update this report with evidence and go/no-go recommendations.

## References

- Upstream README: https://github.com/Marvisak/VIctory
- Upstream architecture: https://github.com/Marvisak/VIctory/blob/main/docs/architecture.md
- Upstream workspace: https://github.com/Marvisak/VIctory/blob/main/Cargo.toml
