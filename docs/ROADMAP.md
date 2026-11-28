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
- [x] Audit and regression-test GPR aliases, operation-width flags, bounded memory, arithmetic/logic, shifts, stack, control flow, multiply/divide, conditional operations and SSE2 integer/float operations: 85 CPU tests plus iOS ARM64 and Simulator compile checks passed (run 46140930336, commit 0519019).
- [ ] Audit larger x86-64 interpreter/translator candidates for ISA coverage, OS assumptions and licenses.
- [ ] Define the minimum guest ISA, Windows x64 ABI, exception, TLS and unwind requirements.
- [x] Add self-authored fixtures for 8/16/32/64-bit GPR alias reads/writes, EAX zero-extension, high-byte registers and width-specific arithmetic/logic flags.
- [x] Add bounded unaligned guest-memory MOV tests for 8/16/32/64-bit loads/stores and partial-width out-of-bounds rejection.
- [x] Add self-authored register/memory fixtures for MOVZX/MOVSX/MOVSXD zero/sign-extension behavior.
- [x] Add self-authored fixtures for memory arithmetic/logic, INC/DEC/NEG/NOT and register/memory XCHG including flag-preservation semantics.
- [x] Add self-authored fixtures for SHL/SHR/SAR with immediate and CL counts, memory destinations, zero-count behavior, exact-width and over-width results, and deterministic handling of undefined flags.
- [x] Add two/three-operand signed IMUL fixtures for register, memory and immediate sources, signed overflow and undefined-flag preservation.
- [x] Add fixtures for immediate stores, sign-extended immediate pushes/stack restoration, and 16/32-bit LEA destination semantics.
- [x] Add 8/16/32/64-bit DIV/IDIV fixtures for register/memory divisors, result pairs, divide-by-zero and quotient overflow.
- [x] Add ADC/SBB fixtures for register and memory destinations, carry-in/borrow-in, wraparound and signed overflow.
- [x] Add CMOVcc/SETcc fixtures for taken/not-taken data movement, register/memory byte stores and flag preservation.
- [x] Add BSWAP/BSF/BSR fixtures for 32/64-bit byte swapping, bit indices, zero-source behavior and bounded memory sources.
- [x] Add XADD register/memory fixtures for old-value exchange, arithmetic writeback and flag behavior.
- [x] Add memory PUSH/POP fixtures for bounded source/destination access, stack restoration and POP [RSP] post-increment addressing.
- [x] Add CMPXCHG register/memory success and failure fixtures with accumulator results and comparison flags.
- [x] Add one-operand MUL/IMUL fixtures for accumulator register pairs, high/low products, signed/unsigned overflow and memory sources.
- [x] Add packed SSE2 fixtures for PADD/PSUB at all integer lane widths, lane-local wraparound and PAND/PANDN/POR/PXOR memory/register sources.
- [x] Add PCMPEQB/W/D compare-mask and PMOVMSKB bit-extraction fixtures for XMM operands.
- [x] Add all eight PUNPCKL/H byte/word/dword/qword interleave fixtures and a bounded memory-source case.
- [x] Add PSHUFD immediate lane-selection/reversal/broadcast fixtures for register and unaligned memory sources.
- [x] Add PSRL/PSLL/PSRA lane-shift and PSRLDQ/PSLLDQ byte-shift fixtures for sign fill, lane overflow and full-register clearing.
- [x] Add MOVDQA aligned transfer and misalignment-rejection fixtures, contrasted with MOVDQU unaligned access.
- [x] Add MOVD/MOVQ low 32/64-bit GPR, memory and XMM transfer fixtures, including XMM upper-byte clearing.
- [x] Add PSHUFLW/PSHUFHW fixtures for low/high word permutations, preserved opposite halves and bounded memory sources.
- [x] Add PINSRW/PEXTRW fixtures for the architecturally distinct ModRM operand directions, r32/m16 insertion sources, and zero-extended register extraction.
- [x] Add packed/scalar single-precision SSE2 ADD/SUB/MUL/DIV/SQRT/MIN/MAX fixtures, including memory scalar sources, NaN source-selection behavior and scalar upper-lane preservation (85 CPU tests; run 46140930336).
- [ ] Expand self-authored fixtures for wider SIMD, additional memory corner cases and Windows x64 calling conventions.
- [ ] Verify executable-memory/JIT feasibility under supported iOS signing and entitlement rules.
- [ ] Measure correctness, speed, memory and thermal behavior on an actual A14 device.
- [ ] Make a documented go/no-go decision before implementing the full loader.

## Phase 2 — Native iOS Foundation
- [x] Establish Rust workspace and module boundaries (scaffold).
- [x] Add portable unit tests and iOS-target compile CI.
- [x] Add safe PE architecture detection.
- [ ] Design Swift-to-Rust bridge.
- [ ] Add iOS app shell and runtime diagnostics.

## Phase 3 — Graphics Feasibility
- [x] Define backend-neutral console GPU resource abstractions: buffer/texture descriptors, a backend allocation trait, and shared-budget ownership wrappers.
- [x] Add an iOS-native Metal backend for MTLDevice, MTLBuffer, 2D/array MTLTexture, MTLCommandQueue and empty command-buffer submission smoke test.
- [x] Add an offscreen Metal diagnostic scene that clears a BGRA8 target and draws a self-authored three-vertex triangle using a runtime-compiled MSL shader (compile validation only until run on an Apple GPU).
- [x] Add bounded BGRA8 CPU upload/readback and center-versus-clear-corner pixel validation for the triangle diagnostic (compile validation only until run on an Apple GPU).
- [ ] Add a native iOS test harness to execute the diagnostic and report sampled pixels on A14 hardware.
- [ ] Prototype a shader IR-to-MSL/Metal path with self-authored shaders.
- [ ] Map A14 GPU features and identify missing hardware capabilities.
- [ ] Measure frame time, memory and sustained thermal behavior.

## Phase 4 — Resource Pipeline
- [x] Define initial versioned IXR research package format.
- [x] Build bounded resource index parser.
- [x] Implement caller-buffer range reads.
- [x] Add basic LRU chunk cache.
- [ ] Validate upstream format semantics against public specifications and synthetic fixtures.
- [x] Add bounded file-backed IXRP streaming via Read + Seek; payload bytes are read into caller-owned buffers, and the metadata index is capped at 16 MiB.
- [ ] Add chunk tables and decompression.
- [ ] Add corrupted-input and memory-pressure coverage.
- Note: the current IXRP prototype is not an adapter for the upstream game's actual archive formats.

## Phase 5 — Memory Budget & Device Integration
- [x] Add a cloneable atomic MemoryBudget with live/peak/available counters and RAII reservations.
- [x] Connect ChunkCache to a shared budget; account for insert, replacement LRU eviction, clear and explicit evict_to.
- [ ] Define and measure a configurable device memory ceiling and safety reserve on iPhone 12 mini.
- [x] Add a budgeted, fixed-capacity decompression workspace for compressed input and decoded output buffers, with overflow/budget/allocation checks and bounded decoder output.
- [ ] Integrate a concrete codec and stream chunks from PackageReader into the workspace.
- [x] Add a backend-neutral GPU allocation contract that reserves estimated buffer/texture payload bytes before backend allocation and releases reservations with resource ownership.
- [ ] Connect actual runtime and native Metal allocations to the shared budget.
- [ ] Add iOS memory-pressure callbacks and runtime telemetry.
- [ ] Build/install a native iOS app shell on iPhone 12 mini.
- [ ] Run CPU, graphics, resource and memory stress tests on-device.
- [ ] Record crashes, thermal behavior and frame pacing; set realistic next-device targets.
