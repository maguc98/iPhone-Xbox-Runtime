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

## CPU execution candidate screening

The first pass distinguishes an instruction decoder from a complete runtime. None of the candidates below is a drop-in replacement for VIctory's Windows/Xbox runtime.

| Candidate | What its own project documentation says | IXR assessment |
|---|---|---|
| [iced-x86](https://github.com/icedland/iced) | Rust x86/x64 instruction decoder/disassembler/assembler, MIT, with a no_std option. | Selected for the first narrow experiment. It decodes instructions; it does not execute their semantics, translate blocks to ARM64, or implement Windows APIs. |
| [FEX](https://github.com/FEX-Emu/FEX) | User-mode x86/x86-64 emulation for ARM64 Linux, with an x86-64 root filesystem and Linux distributions as its documented environment. | Not an iOS/Windows-PE runtime. Its Linux host and guest ABI assumptions need replacement before it could be considered. |
| [Box64](https://github.com/ptitSeb/box64) | Runs x86-64 Linux programs on non-x86-64 Linux systems, including ARM64, using native Linux system libraries and a dynamic recompiler. | Not directly reusable as a Windows/Xbox PE loader or Win32 HLE. |
| [QEMU user-mode](https://www.qemu.org/docs/master/user/) | The documented user-mode guests are Linux and BSD; system-call translation bridges guest OS calls to the host kernel. | Its TCG may be useful as a CPU-emulation research reference, but its user-mode OS integration is not the Windows/Xbox environment IXR needs. |
| [Unicorn Engine](https://github.com/unicorn-engine/unicorn) | Multi-architecture CPU emulation including x86-64 and ARM64; README states GPLv2 and lists macOS, Linux, Android, BSD and other hosts. | Potential later instruction-semantic reference, but GPL obligations and an iOS-device build/JIT path are unresolved. It is not selected or integrated. |

### IXR CPU proof added

- Added `crates/ixr-cpu` using `iced-x86 1.22.0` (MIT). It enables `std`, `decoder`, and `instr_info`; the last feature exposes the instruction memory-size metadata used to validate 128-bit SIMD memory operands.
- The interpreter currently handles a deliberately limited set: 8/16/32/64-bit GPR register MOV/ADD/ADC/SUB/SBB/CMP/AND/OR/XOR/TEST/INC/DEC/NEG/NOT/SHL/SHR/SAR/XCHG/XADD/BSWAP/BSF/BSR plus MOVZX/MOVSX/MOVSXD, CMOVcc, SETcc, CMPXCHG and one/two/three-operand MUL/IMUL; 32-bit writes zero-extend and 8/16-bit writes preserve the other parent-register bits; the legacy AH/BH/CH/DH aliases are modeled when decoded without a REX prefix. LEA supports 16/32/64-bit destination aliases. MOV to bounded memory accepts supported register and immediate sources; PUSH supports register, bounded 64-bit memory and sign-extended imm8/imm32 forms; POP supports register and bounded 64-bit memory destinations. POP computes RSP-based memory destinations after the stack pointer has advanced, while PUSH reads its memory source before decrementing RSP. Arithmetic and logic flags (CF/ZF/SF/OF/PF) are calculated at the operation width. CMOVcc uses those same conditions for 16/32/64-bit GPR destinations; SETcc writes a condition result to an 8-bit GPR or bounded byte-memory destination. Both preserve all flags. BSWAP reverses bytes in 32/64-bit GPRs without changing flags. BSF/BSR return the lowest/highest set-bit index, set ZF for a zero source while preserving the destination (whose value is undefined), and leave other undefined flags unchanged. XADD supports register/register and bounded memory/register forms, returns the old destination in the source register and updates arithmetic flags like ADD. ADC/SBB include the incoming CF in the arithmetic and compute width-specific carry/borrow and signed overflow flags for register and memory destinations. INC/DEC preserve CF, NOT preserves all flags, NEG sets CF/OF according to two's-complement negation. XCHG supports register/register and bounded memory/register forms without changing flags. SHL/SHR/SAR support immediate and CL counts; zero count preserves all state, exact-width counts produce the defined zero/sign-fill result and corresponding CF, over-width counts produce bounded zero/sign-fill results while undefined CF is normalized deterministically, and OF is normalized to false for multi-bit shifts. Two/three-operand signed IMUL accepts register, memory and immediate sources, truncates to destination width and sets CF/OF on signed overflow; SF/ZF/PF remain unchanged because x86 leaves them undefined for IMUL. One-operand MUL/IMUL supports register and bounded memory sources at 8/16/32/64 bits, writes the full product to AL/AH, DX:AX, EDX:EAX or RDX:RAX, and sets CF/OF for unsigned high-half or signed overflow respectively. CMPXCHG supports register/register and bounded memory/register forms, compares the width-matched accumulator to the destination, writes the source on equality or returns the old destination in the accumulator on inequality, and updates flags as SUB. This CMPXCHG prototype is single-threaded and does not provide hardware atomicity, locking or memory-order guarantees. DIV/IDIV support register and bounded memory divisors at 8/16/32/64 bits, use the architectural accumulator/high-register pairs, and detect divide-by-zero and quotient overflow via explicit interpreter errors; this is not a full guest exception dispatcher. Scalar guest-memory MOV and arithmetic/logic/unary/shift/XCHG operations support 1/2/4/8-byte transfers with base/index/scale/displacement addressing and full-range bounds checks. Immediate stores include sign-extension of imm32 for qword destinations. MOVZX/MOVSX also accept supported narrow memory sources. LEA, CALL/RET, PUSH/POP and LEAVE remain limited to their explicitly implemented 64-bit forms.
- Added bounded SSE2 coverage: 16 XMM registers, 128-bit MOVDQA register transfers and 16-byte-aligned memory transfers (misaligned access returns a dedicated error), MOVDQU register/memory transfers (including unaligned guest addresses), MOVD (low 32-bit) and MOVQ (low 64-bit) scalar transfers between GPR/memory and XMM (loads clear the unused upper XMM bytes), PXOR/PAND/PANDN/POR, packed PADD/PSUB byte/word/dword/qword lanes (independent wrapping lane arithmetic), PCMPEQB/W/D all-ones/zero lane masks, PMOVMSKB byte-sign-bit extraction into a zero-extended 32-bit GPR, all eight PUNPCK low/high byte/word/dword/qword interleave forms for register and memory sources, PSHUFLW/PSHUFHW immediate control-byte selection for low/high word lanes and PSHUFD dword selection/broadcast for register and memory sources, PSRL/PSLL word/dword/qword logical shifts, PSRA word/dword arithmetic shifts, and PSRLDQ/PSLLDQ whole-register byte shifts; PINSRW insertion from an r32 register or bounded m16 source and PEXTRW zero-extended extraction to r32; plus single-precision ADD/SUB/MUL/DIV/SQRT/MIN/MAX in packed and scalar forms. Scalar forms preserve the upper 96 bits of the destination XMM register. MIN/MAX follow the SSE source-selection rule for NaNs and equal values. The floating-point prototype uses host IEEE-754 `f32` operations and does not model MXCSR control, status flags, denormal modes or SIMD floating-point exceptions. Counts beyond a lane width clear logical/left-shift lanes or sign-fill arithmetic-right lanes. PADDQ remains covered as the two-lane 64-bit case. This is **not AVX or AVX2 support**.
- Added a bounded 64 KiB guest byte array. Scalar GPR memory MOV and 128-bit SIMD memory accesses validate their entire range before reading or writing. Scalar MOV covers 1/2/4/8-byte transfers; SIMD operations validate all 16 bytes. No guest address is treated as a host pointer. RSP-backed CALL/RET/PUSH/POP/LEAVE all use the same bounded guest memory.
- CI uses self-authored instruction byte fixtures. The tests cover register arithmetic, width-aware flags and conditional branches, loops, stack frames, unaligned scalar and SIMD memory transfers, 128-bit PXOR memory source, PADDQ lane arithmetic, partial-width out-of-bounds memory, MOVZX/MOVSX/MOVSXD from register and memory sources, memory-destination ADD/SUB/CMP/AND/OR/XOR/TEST, register/memory INC/DEC/NEG/NOT, register/memory XCHG, and register/memory SHL/SHR/SAR with immediate and CL counts. Flag tests validate INC/DEC CF preservation, NOT flag preservation, NEG overflow, XCHG flag preservation, shift carry/overflow/sign behavior and zero-count state preservation. Other coverage includes unsupported instructions, step limits and invalid branch targets.
- Self-authored fixtures also validate MOV immediate-to-memory stores at 8/16/32/64-bit widths (including qword sign-extension), PUSH imm8/imm32 sign extension and stack restoration, LEA EAX/AX zero-extension/partial-preservation behavior, DIV/IDIV quotient and remainder pairs, memory divisors, divide-by-zero and signed/unsigned quotient overflow.
- Self-authored fixtures also validate ADC/SBB register and memory destinations with carry-in/borrow-in, byte wraparound, dword signed overflow and memory writeback.
- Self-authored fixtures also verify CMOVE taken/CMOVNE not taken, SETE to AL and SETNE to byte memory, preservation of all tracked flags for both conditional data-operation families, BSWAP byte order for 32/64-bit registers, and BSF/BSR register/memory and zero-source behavior.
- Self-authored fixtures also cover XADD register and bounded memory forms, old-destination exchange, width truncation, carry and signed overflow; CMPXCHG register/memory match and mismatch paths; and one-operand MUL/IMUL low/high result pairs, signed/unsigned overflow and bounded memory sources.
- Self-authored stack fixtures validate PUSH qword memory sources, POP qword memory destinations, RSP restoration, and the post-increment address calculation for POP [RSP].
- Self-authored vector fixtures also cover PADD/PSUB at 8/16/32/64-bit lane widths, lane-local wraparound without cross-lane carry, and PAND/PANDN/POR/PXOR with both XMM and bounded memory sources.
- Self-authored SSE2 fixtures also validate PCMPEQB/W/D lane masks and PMOVMSKB bit extraction, including bounded 128-bit vector sources.
- Self-authored vector fixtures also validate all eight PUNPCKL/H byte/word/dword/qword interleave forms, expected interleave ordering, and a bounded 128-bit memory source.
- Self-authored SIMD fixtures also verify PSHUFD lane control fields, reversing and broadcast patterns, and unaligned bounded memory sources.
- Self-authored SSE2 fixtures also cover logical/arithmetic lane shifts, over-width count behavior, and PSRLDQ/PSLLDQ byte shifts including the 16-byte clear boundary.
- Self-authored vector fixtures also distinguish aligned MOVDQA loads/stores from unaligned MOVDQU, validate XMM register transfers and check that misaligned MOVDQA is rejected.
- Self-authored fixtures validate MOVD/MOVQ scalar transfers between GPR, memory and XMM (including XMM upper-byte clearing), and PSHUFLW/PSHUFHW low/high word lane permutations with register and memory sources.
- Self-authored fixtures validate PINSRW register/memory insertion and PEXTRW zero-extension using the distinct ModRM operand directions, plus packed/scalar single-precision arithmetic, square root, min/max NaN selection, scalar memory sources and upper-lane preservation.
- The latest validated CPU-audit/SSE2 floating-point commit (`0519019b8a99391fc346c858002f1a0a5145f1f1`) passed GitHub Actions run [46140930336](https://github.com/maguc98/iPhone-Xbox-Runtime/actions/runs/46140930336): 85 CPU unit tests passed, and both iOS ARM64 and iOS Simulator compile checks passed. This remains a small interpreter validation slice. It does not emit ARM64 code, implement a complete guest address space, support AVX/AVX2, x87, all x86-64 instructions, Windows ABI, exceptions, TLS, or game compatibility. It is not an iPhone device execution test.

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

## Strategy / gate decision

Do not port the upstream repository wholesale, and do not let the custom `IXRP` resource format become the main milestone before execution feasibility is known.

1. Keep auditing and build only independent, testable IXR components.
2. First gate: prove an x86-64 guest instruction execution path on ARM64 using a self-authored toy fixture, with no game input. Include the Windows x64 ABI and iOS executable-memory/signing constraints in the gate.
3. Second gate: prove one minimal graphics workload can be represented and rendered through Metal, then establish which upstream shader semantics can be translated.
4. Only after both gates pass, prioritize game-format ingestion, file-backed streaming, decompression and memory-pressure policy.
5. If either gate fails under supported iOS constraints or the A14 memory/thermal budget, stop and reassess rather than claiming that more resource code makes the game runnable.

## Next concrete milestone

**M1: ARM64 guest-execution feasibility spike**
- [x] Screen initial emulator/decoder candidates and record their OS-ABI and license boundaries.
- [x] Add a portable x86-64 instruction decoder and bounded arithmetic interpreter probe.
- [x] Extend the interpreter with GPR arithmetic, CF/ZF/SF/OF flags, conditional control flow, RSP-backed CALL/RET and PUSH/POP, and bounded 64-bit guest memory (run 46130423470 passed host tests and both iOS compile targets).
- [x] Test scaled-index addressing, signed/unsigned branch conditions and stack register preservation using self-authored byte fixtures.
- [x] Add a first SSE2 subset (XMM MOVDQU/PXOR/PADDQ) and validate aligned/unaligned guest-memory paths (26 CPU tests and both iOS compile targets passed in run 46131184999).
- [x] Add and test 8/16/32/64-bit GPR alias semantics, including 32-bit zero extension, partial-width preservation and width-specific arithmetic/logic flags.
- [x] Extend bounded scalar guest-memory MOV to 1/2/4/8-byte loads and stores with unaligned access and full-range bounds checks.
- [x] Add MOVZX/MOVSX/MOVSXD for supported register and narrow-memory sources, including zero/sign extension.
- [x] Add bounded memory-destination arithmetic/logic operations (ADD/SUB/CMP/AND/OR/XOR/TEST), unary INC/DEC/NEG/NOT, and register/memory XCHG with flag-preservation tests.
- [x] Add bounded 8/16/32/64-bit SHL/SHR/SAR register and memory forms with immediate/CL counts and tested flag behavior.
- [x] Add two/three-operand signed IMUL for register, memory and immediate sources with width truncation and CF/OF overflow tests.
- [x] Add MOV immediate-to-memory stores and PUSH imm8/imm32 sign extension on the bounded virtual stack.
- [x] Expand LEA destination semantics to 16/32/64-bit aliases.
- [x] Implement bounded 8/16/32/64-bit DIV/IDIV with architectural register-pair results and explicit zero/overflow errors.
- [x] Add width-aware ADC/SBB register and memory operations with carry-in/borrow-in and CF/OF tests.
- [ ] Expand additional integer instructions, stack-frame edge cases and wider SIMD coverage.
- [ ] Determine whether a full x86-64 ISA/ABI execution engine can meet iOS security and A14 performance constraints.
- [ ] Decide whether a larger interpreter/translator can cover the required x86-64 ISA, including SSE/AVX2, flags, memory and control flow.
- [ ] Determine whether generated ARM64 code can be executed under the intended iOS signing path, without bypassing platform security.
- [ ] Measure instruction coverage, correctness, execution overhead, memory use and thermal behavior on an actual A14 device.

## References

- Upstream repository and license: https://github.com/Marvisak/VIctory
- Upstream architecture: https://github.com/Marvisak/VIctory/blob/main/docs/architecture.md
- Upstream workspace manifest: https://github.com/Marvisak/VIctory/blob/main/Cargo.toml
- iced-x86 Rust source manifest: https://github.com/icedland/iced/blob/master/src/rust/iced-x86/Cargo.toml
- FEX README: https://github.com/FEX-Emu/FEX
- Box64 README: https://github.com/ptitSeb/box64
- QEMU user-mode documentation: https://www.qemu.org/docs/master/user/
- Unicorn Engine README: https://github.com/unicorn-engine/unicorn
- Apple JIT entitlement documentation: https://developer.apple.com/documentation/BundleResources/Entitlements/com.apple.security.cs.allow-jit
- Apple App Review Guidelines, section 2.5.2: https://developer.apple.com/app-store/review/guidelines/
