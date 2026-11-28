# VIctory → iOS ARM64 Compatibility Audit

Status: Not yet audited
Audit target: Current upstream VIctory source snapshot
Destination: iOS device ARM64
Purpose: Determine what can be reused, adapted, or replaced.

## Audit checklist

- [ ] Record upstream URL, commit SHA, and license.
- [ ] Inventory crates/modules and build scripts.
- [ ] Inventory dependencies and target-specific features.
- [ ] Identify Windows/Win32 assumptions.
- [ ] Identify D3D12/DXGI and shader pipeline dependencies.
- [ ] Identify executable loading and binary-format assumptions.
- [ ] Identify dynamic code generation/JIT use and iOS restrictions.
- [ ] Identify filesystem, threading, networking, and synchronization assumptions.
- [ ] Check unsafe code and architecture-specific instructions.
- [ ] Verify compilation feasibility for aarch64-apple-ios.
- [ ] Separate pure Rust reusable components from platform-specific layers.

## Classification

| Component | Classification | Evidence | Action |
|---|---|---|---|
| TBD | Reuse / Adapt / Replace / Blocked | TBD | TBD |

## Required conclusion

The audit must end with a source-backed decision matrix and a small, reproducible compile experiment. No iOS compatibility claims should be made before the relevant build is verified.
