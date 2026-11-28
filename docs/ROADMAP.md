# IXR Roadmap

## Phase 0 — Architecture & Compatibility Audit
- [ ] Verify VIctory repository state and license.
- [ ] Inventory workspace crates and dependency graph.
- [ ] Identify Windows-only code, APIs, and graphics dependencies.
- [ ] Classify reusable, replaceable, and non-portable components.
- [ ] Document iOS ARM64 toolchain and signing constraints.
- [ ] Produce a reuse/replace decision matrix.

## Phase 1 — Native Foundation
- [ ] Establish Rust workspace and module boundaries.
- [ ] Add portable unit tests.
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
