# IXR Roadmap

## Phase 0 — Architecture & Compatibility Audit
- [x] Verify VIctory repository state, workspace architecture and GPL-3.0-or-later license.
- [x] Inspect manifests for all main upstream crates.
- [x] Inspect representative PE, loader, formats, pipeline, shader, GPU and HLE source entry points.
- [x] Record portable candidates, Windows-only boundaries, DXIL/D3D12 coupling and iOS gaps.
- [x] Record code-reuse and third-party attribution constraints.
- [x] Add an independent PE32+ machine-header inspector in crates/ixr-image.
- [x] Screen initial x86-64 emulator/decoder candidates and record OS-ABI and license boundaries.
- [x] Confirm the new PE parser and CPU probe pass host tests and iOS target compile checks in CI (run 46129581838 passed).
- [ ] Complete a full unsafe/build-script/target-API scan before any upstream code reuse.

## Phase 1 — CPU / Runtime Feasibility (highest priority)
- [x] Add a bounded x86-64 interpreter probe using the MIT-licensed iced-x86 decoder.
- [x] Add 64-bit GPR arithmetic/logical operations, CF/ZF/SF/OF/PF flags, conditional branches and bounded scalar guest memory.
- [x] Add LEA, RBP stack frames, LOOP/LOOPE/LOOPNE/JRCXZ, RSP-backed CALL/RET/PUSH/POP/LEAVE.
- [x] Add bounded SSE2 subset: 16 XMM registers; aligned MOVDQA and unaligned MOVDQU; MOVD/MOVQ transfers; PINSRW (r32/m16) and PEXTRW (zero-extended r32); packed integer logic/arithmetic/compare/interleave/shuffle/shift operations; and single-precision packed/scalar ADD/SUB/MUL/DIV/SQRT/MIN/MAX. MXCSR exception flags and AVX/AVX2 are not implemented.
- [x] Audit and regression-test GPR aliases, operation-width flags, bounded memory, arithmetic/logic, shifts, stack, control flow, multiply/divide, conditional operations and SSE2 integer/float operations: 85 CPU tests plus iOS ARM64 and Simulator compile checks passed (run 46140930336).
- [ ] Audit larger x86-64 interpreter/translator candidates for ISA coverage, OS assumptions and licenses.
- [ ] Define the minimum guest ISA, Windows x64 ABI, exception, TLS and unwind requirements.
- [x] Add self-authored fixtures for 8/16/32/64-bit GPR alias reads/writes, EAX zero-extension, high-byte registers and width-specific arithmetic/logic flags.
- [x] Add self-authored bounded memory and instruction semantic regression fixtures across the implemented subset.
- [ ] Expand self-authored fixtures for wider SIMD, additional memory corner cases and Windows x64 calling conventions.
- [ ] Verify executable-memory/JIT feasibility under supported iOS signing and entitlement rules.
- [ ] Measure correctness, speed, memory and thermal behavior on an actual A14 device.
- [x] Connect the bounded interpreter to raw x86-64 program resources owned by Runtime; reserve code and guest-memory bytes before allocation and report final RAX/RIP.
- [ ] Make a documented go/no-go decision before implementing the full loader.

## Phase 2 — Native iOS Foundation
- [x] Establish Rust workspace and module boundaries (scaffold).
- [x] Add portable unit tests and iOS-target compile CI.
- [x] Add safe PE architecture detection.
- [x] Add Swift-to-Rust C ABI diagnostic boundary and true iOS ARM64 unsigned IPA packaging in CI.
- [ ] Execute the Rust→Metal diagnostic on physical iPhone 12 mini and capture sampled-pixel report.

## Phase 3 — Graphics Feasibility
- [x] Define backend-neutral GPU resource abstractions with shared-budget ownership wrappers.
- [x] Add iOS-native Metal backend and command-queue smoke test.
- [x] Add offscreen self-authored triangle diagnostic scene with runtime-compiled MSL.
- [x] Add bounded BGRA8 upload/readback and sampled-pixel validation (device execution pending).
- [x] Stream a decoded IXRP v2 BGRA8 range through the iOS C ABI into a budgeted Metal texture and verify full readback equality on iPhone 12 mini (physical test passed; 16×32 texture, 2048 bytes, two chunks, byte match, budget restored from 356 to 212).
- [ ] Repeat v2-to-Metal upload/readback five times and validate stable shared-budget release on iPhone 12 mini.
- [ ] Prototype a shader IR-to-MSL/Metal path with self-authored shaders.
- [ ] Map A14 GPU features and identify missing hardware capabilities.
- [ ] Measure frame time, memory and sustained thermal behavior.

## Phase 4 — Resource Pipeline
- [x] Define initial versioned IXR research package format.
- [x] Build bounded resource index parser.
- [x] Implement caller-buffer range reads.
- [x] Add basic LRU chunk cache.
- [x] Add bounded file-backed IXRP streaming via Read + Seek; payload reads are caller-buffer bounded and metadata index capped at 16 MiB.
- [x] Integrate streaming range reads with LRU cache through the loader crate, with cache-hit reporting and cache-pressure fallback.
- [x] Add budget-first cache copy insertion so streaming cache copies reserve shared memory before allocation.
- [x] Add bounded stream-to-decode helper using fixed workspace buffers and caller-supplied decoder callback.
- [x] Reserve package-index memory against shared MemoryBudget before index allocations, and release it with reader lifetime.
- [x] Add an inspect-only RPF9 64-byte header recognizer that validates the magic and preserves raw bytes without interpreting the TOC.
- [ ] Reconcile conflicting public RPF9 header-field descriptions against reproducible, lawfully accessible fixtures; no TOC or payload parser until field semantics are established.
- [ ] Validate upstream format semantics against public specifications and synthetic fixtures.
- [x] Add a codec-neutral bounded stream-to-decode API that reads one chunk into a budgeted workspace and invokes a caller-supplied decoder.
- [x] Add a bounded zlib-wrapped DEFLATE codec using flate2's pure-Rust backend; validate invalid, truncated, trailing-input, and undersized-output cases.
- [x] Add memory-budgeted chunk descriptors with contiguous compressed/decoded range validation and stored/zlib codec tags.
- [x] Add loader dispatch for stored and zlib chunks, decoded LRU caching, and multi-chunk decoded-range scheduling.
- [x] Let Runtime register memory-budgeted chunk tables and load arbitrary decoded ranges through its owned PackageReader, workspace, and LRU cache.
- [x] Define a stable IXCT v1 per-resource chunk-table sidecar record with budget-first parsing and caller-buffer serialization.
- [x] Add IXRP v2 multi-resource writer and file-backed reader with embedded IXCT tables and selective decoded-range reads.
- [x] Add bounded Runtime LRU caching for parsed v2 IXCT tables and shared decoded-chunk LRU reuse for v2 ranges.
- [x] Add multi-resource sequential-read, decoded-cache-hit, cache-pressure eviction, and stop-release tests.
- [x] Add a bounded host-side per-resource packer that independently compresses chunks and retains Zlib only when it saves at least the configured threshold; otherwise chunks are stored unchanged.
- [x] Add a multi-resource IXRP v2 package assembler and trailing versioned index that embeds IXCT records; PackageReader lazily loads metadata and streams decoded ranges.
- [ ] Add content-hash deduplication and an auditable asset manifest before creating distributable resource packs.
- [ ] Validate actual game-source archive semantics only against a documented format specification or authorized sample files.
- [ ] Add corrupted-input and larger adversarial memory-pressure coverage.
- [ ] Run multi-resource v2 cache-pressure and sustained streaming tests on iPhone 12 mini.
- Note: IXRP v1/v2 and IXCT are self-authored research formats, not adapters for actual game archives. Zlib-wrapped DEFLATE and stored chunks are generic codecs, not GTA-specific archive codecs. IXCT v1 is embedded in IXRP v2, and Runtime exposes v2 decoded-range reads through the iOS C ABI.

## Phase 5 — Memory Budget & Device Integration
- [x] Add cloneable atomic MemoryBudget with live/peak/available counters and RAII reservations.
- [x] Connect ChunkCache to shared budget accounting and eviction.
- [x] Add bounded decompression workspace with reservations, fixed buffers and checks.
- [x] Add backend-neutral GPU allocation budget contract.
- [x] Connect PackageReader chunk reads to the fixed decompression workspace through a bounded decoder callback.
- [x] Charge package index bytes plus a conservative HashMap-storage estimate to the shared MemoryBudget.
- [x] Integrate zlib and stored chunk decoding from PackageReader into fixed DecompressionWorkspace buffers.
- [x] Cache decoded chunks through the shared LRU cache, with cache-pressure fallback.
- [x] Runtime creates per-load fixed workspaces from validated table maxima; workspace, table, package index, and cached payload reservations share one budget.
- [ ] Add further codecs only when required by a documented container specification.
- [x] Attach the Runtime-owned Metal GraphicsDevice to the shared MemoryBudget and reserve the diagnostic render target during GPU execution.
- [x] Add a device-callable persistent Metal resource probe: retain a 256×256 RGBA8 texture and 64 KiB storage buffer through budgeted RAII wrappers, then explicitly release both through the SwiftUI/C ABI controls.
- [ ] Extend accounting to every production GPU allocation and transient staging/readback buffer; measure backend-private allocation overhead (the current probe reports estimated payload only).
- [ ] Add iOS memory-pressure callbacks and runtime telemetry.
- [x] Reserve raw guest program bytes and default interpreter guest-memory bytes during Runtime CPU execution.
- [ ] Measure a device-specific ceiling and safety reserve on iPhone 12 mini (not yet measured).
- [ ] Install/run native iOS app and stress test on-device.

## Phase 6 — Runtime Bootstrap
- [x] Add validated lifecycle transitions (Created → Initializing → Ready → Running → Stopped; failure path to Failed).
- [x] Bootstrap shared memory budget and resource cache.
- [x] Add subsystem readiness flags for memory, resource, CPU and graphics.
- [x] Gate runtime start on graphics-ready notification from the platform bridge.
- [x] Add invalid-config, illegal-transition, start-gate and shutdown-release tests.
- [x] Connect file-backed PackageReader ownership to Runtime; package indexes share the runtime budget and are released on stop.
- [x] Make Runtime own registered chunk tables and expose decoded-range reads; stop releases chunk tables, readers, and the LRU cache.
- [x] Connect the bootstrap coordinator to the Swift/iOS FFI entrypoint.
- [x] Connect Runtime-owned IXRP v2 packages to decoded-range reads and expose the API through the iOS C ABI with a SwiftUI device probe.
- [x] Execute a bounded raw x86-64 validation program loaded from a Runtime-owned resource; interpreter guest memory is fallibly allocated and budget-reserved during execution.
- [ ] Implement a persistent guest address space, decoded/chunked executable resource mapping, and Windows x64 ABI/process semantics.
- [x] Attach the Metal backend lifetime to the persistent Runtime handle and share its MemoryBudget.
- [ ] Add recoverable initialization errors, structured logs and diagnostics.

## Phase 10 — x86-64 Execution and ABI Foundation
- [x] Connect a self-authored x86-64 program resource through Runtime and the C ABI into the bounded Rust interpreter; verify RAX/RIP/byte count and release runtime-owned memory on stop.
- [x] Add a bounded Windows x64 integer-call entry frame: RCX/RDX/R8/R9, 32-byte shadow space, fifth-and-later stack arguments, callee-entry RSP alignment, and guest return address; validate with a seven-argument synthetic function.
- [x] Replace the interpreter's private fixed-size byte vector with a shared-budget multi-region GuestAddressSpace supplied by ixr-memory; all CPU data and stack accesses now resolve through mapped guest virtual-address ranges.
- [x] Let Runtime retain a 1 MiB data region and a separate 1 MiB stack region across interpreter calls; self-authored tests verify high-VA reads/writes, repeated-run reuse, allocation rollback and release on stop.
- [x] Map raw x86-64 resource bytes into a bounded guest code region and fetch instruction bytes from GuestAddressSpace rather than a host-side code slice.
- [x] Map validated PE32+ image headers and sections into the shared guest address space; connect the declared executable-section entry point to the interpreter and validate it with a self-authored PE fixture.
- [x] Add budgeted 4 KiB guest-page R/W/X metadata. New pages are read/write and non-executable; PE headers and sections receive rights from their section characteristics.
- [x] Enforce guest W^X: reject any protection update or section-permission merge that would make a page both writable and executable; failed range updates are transactional.
- [x] Apply the supported AMD64 DIR64 base-relocation entries and skip ABSOLUTE padding entries; validate relocation and failure-before-mutation cases with synthetic fixtures.
- [x] Parse PE import descriptors and symbol names/ordinals as metadata. Import Address Table resolution and Windows API emulation are not yet implemented.
- [ ] Add a bounded guest heap allocator and guard regions.
- [ ] Implement actual Windows API behavior behind HLE shims for the minimum APIs required by a verified target binary. Guest shim dispatch alone is not API emulation.
- [ ] Extend ABI coverage to floating-point/vector arguments, aggregate classification, unwind metadata, and exceptions before claiming broader Windows x64 ABI compatibility.
- [x] Verify Phase 10.6 with CI Run #518: Rust host tests, iOS ARM64 and simulator builds, SwiftUI Metal Probe builds, and unsigned device IPA packaging all passed. This is build verification only; a physical iPhone launch and GTA VI compatibility test remain pending.
- [x] Add a bounded PE import resolver interface for name and ordinal imports. It resolves only to already-mapped executable Guest addresses and patches the image IAT.
- [x] Preflight every import and writable IAT slot before committing any IAT writes; unresolved symbols, invalid pointers, and non-executable shim addresses fail without partial table mutation.
- [x] Add self-authored two-section PE fixtures with a writable `.idata` section, a separate RX guest shim page, name/ordinal imports, and failure-path tests.
- [x] Verify Phase 10.7 loader-level IAT resolution with CI Run #522: Rust host tests, iOS ARM64 and simulator builds, SwiftUI Metal Probe builds, and unsigned device IPA packaging all passed.
- [x] Add a Runtime-owned, bounded HLE import metadata registry with DLL normalization, named/ordinal keys, duplicate/capacity checks, and API-ID-to-guest-shim address mapping.
- [x] Connect the Runtime HLE registry to PE import resolution and validate each registered shim address against executable guest page permissions.
- [x] Extend the bounded x86-64 interpreter to dispatch indirect CALL r/m64 targets into separately mapped executable guest pages, fetch from guest RX memory, and return through RET under the existing instruction-step limit.
- [x] Add a synthetic PE end-to-end probe: resolve named and ordinal imports, patch both IAT slots, call an external guest shim, and verify the shim's RAX result returns to the PE entry point. The test shim returns a sentinel value; it does not implement Windows Sleep semantics.
- [x] Verify Phase 10.10 with CI Run #538: Host tests, iOS ARM64, simulator ARM64/x86_64, SwiftUI Metal Probe builds, and unsigned device IPA packaging all passed. This is CI build/test verification only, not physical-device execution or GTA VI compatibility.
- [x] Expose HLE named/ordinal registration, bounded guest-shim installation, and PE execution with automatic import resolution through the iOS C ABI. Shim bytecode is capped at 512 bytes per shim, each shim gets a dedicated 4 KiB RW→RX page, and the C ABI page pool is capped at 32 shims.
- [x] Verify HLE C ABI entry points with host tests and CI Run #543: iOS ARM64/simulator Rust builds, SwiftUI Metal Probe builds, and unsigned device IPA packaging all passed.
- [x] Add a SwiftUI "HLE IAT Call" probe that creates a self-authored two-import PE fixture, registers named/ordinal imports through the C ABI, installs two bounded guest shims, and calls the existing PE execution API.
- [x] Verify the SwiftUI HLE probe integration with CI Run #551: Host tests, iOS ARM64/simulator builds, simulator and device Xcode builds, and unsigned IPA packaging all passed.
- [ ] Run the HLE IAT Call probe on a physical iPhone 12 mini and capture the runtime report; CI compilation does not verify device execution.
- [ ] Add import forwarding, delay-load import handling, TLS callbacks, and process-startup ordering only as required by verified target binaries.
- [ ] Run the updated IPA on a physical iPhone and validate guest import-call behavior; no GTA VI execution claim is made.

## Phase 9 — RPF9 Header Inspection Bridge (Synthetic Probe)
- [x] Expose the conservative 64-byte RPF9 header recognizer through the iOS C ABI.
- [x] Copy the validated raw header to a caller-provided fixed-size buffer; report raw bytes only, without guessed field names.
- [x] Add C ABI regression tests for valid, truncated, invalid-magic, null-input and undersized-output cases.
- [x] Add an iPhone UI probe using self-authored synthetic bytes to exercise the Rust parser through Swift → C ABI → Rust and verify the returned bytes.
- [ ] Run the RPF9 Header Probe on the iPhone 12 mini and capture the report.
- [ ] Acquire a lawful, reproducible public or user-authorized sample and document provenance/hash before any archive-region inventory work.
- [ ] Reconcile field conflicts against verified fixtures; no TOC parsing, decryption, key recovery, or proprietary asset decoding is included.
