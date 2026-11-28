# IXR Roadmap

## Phase 0 — Architecture & Compatibility Audit
- [x] Verify VIctory repository state and license.
- [x] Read upstream architecture/workspace/toolchain metadata.
- [x] Identify major Windows-only assumptions and D3D12 dependency.
- [x] Preliminary reuse/adapt/replace/blocked matrix.
- [x] Review first candidate crate (`victory-pe`) source and manifest.
- [ ] Audit candidate crate transitive dependencies and target features.
- [ ] Inspect `victory-formats` and `victory-pipeline` candidates.
- [ ] Audit unsafe, build scripts, architecture-specific code, and OS API assumptions.
- [ ] Verify iOS ARM64 compilation feasibility with a reproducible portable-crate experiment.

## Phase 1 — Native Foundation
- [x] Establish Rust workspace and module boundaries (scaffold only).
- [ ] Add portable unit tests and CI.
- [ ] Design Swift-to-Rust bridge.
- [ ] Add iOS app shell and runtime diagnostics.

## Phase 2 — Resource Pipeline
- [ ] Define versioned resource package format.
- [ ] Build resource index.
- [ ] Implement chunk reads and decompression.
- [ ] Add cache and eviction policy.
- [ ] Test random access and corrupted inputs.

## Phase 3 — Memory Budget
- [ ] Define configurable budget.
- [ ] Track runtime, resource, graphics, and transient allocations.
- [ ] Add cache-pressure response and eviction.
- [ ] Add stress tests and telemetry.

## Phase 4 — Graphics
- [ ] Define backend-neutral rendering interface.
- [ ] Build a minimal Metal renderer.
- [ ] Add test scene, textures, and frame telemetry.

## Phase 5 — Device Integration
- [ ] Build and install on iPhone 12 mini.
- [ ] Run resource and memory stress tests.
- [ ] Record crashes, thermal behavior, and frame pacing.
- [ ] Set realistic next-device targets based on measurements.
