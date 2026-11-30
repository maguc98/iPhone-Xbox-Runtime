# Phase 10.19 — A14 CPU Execution Feasibility Benchmark

Date: 2026-11-30

## Objective

Make a measured decision about the existing safe-Rust x86-64 interpreter before expanding it. The target remains iOS ARM64, specifically iPhone 12 mini (A14, 4 GB RAM). CI builds and host timings are not substitutes for device results.

## Current baseline (source audit)

The `ixr-cpu` crate is a bounded safe-Rust interpreter using `iced-x86`. The source describes partial GPR, control-flow, memory/stack, and SSE2 coverage. It explicitly lacks complete ISA coverage, AVX/AVX2, full Windows x64 ABI, exceptions, and generated ARM64 code. Therefore the benchmark must report both correctness coverage and throughput; a speed score without coverage is misleading.

## Test corpus — self-authored, no game assets

Use deterministic programs, each generated from explicit x86-64 instruction bytes and terminated with a sentinel/RET where appropriate:

1. **Integer ALU** — repeated add/sub/xor/imul and register dependencies; checksum result.
2. **Branch/control flow** — loop counter, conditional branches, taken/not-taken ratio; checksum.
3. **Guest memory** — bounded reads/writes over a small working set and a larger working set; checksum and access count.
4. **Stack/call** — nested CALL/RET, PUSH/POP, LEAVE and Windows x64 integer-call frame (RCX/RDX/R8/R9 plus shadow space).
5. **SSE2** — packed integer/scalar operations and XMM moves; checksum vector state.
6. **Mixed workload** — deterministic blend of ALU, branches, memory and SSE2.
7. **Unsupported-instruction probes** — AVX/AVX2 and other known gaps; expected result is a clear unsupported-instruction error, not a crash or silent wrong answer.

Each fixture has a golden result. Run correctness before timing. Timing runs execute the same guest instruction count/workload, warm up, then repeat at least 5 times; report median and range. Avoid comparing different guest work.

## Device protocol

Run on iPhone 12 mini/A14, with device model, iOS version, build hash, battery level, Low Power Mode, and temperature/thermal state recorded. Close unrelated heavy apps. Use a short warm-up, then sustained runs (30–60 seconds per workload) and a longer mixed workload to observe thermal degradation. Do not use plugged-in-only numbers as the headline; record whether plugged in.

Collect:
- guest instructions/s and host elapsed time;
- workload checksum and correctness;
- peak/steady memory footprint if available;
- run-to-run variance;
- device thermal state before/during/after;
- battery delta for the sustained run, if measurable;
- errors/unsupported opcodes.

## Architecture comparison

Compare three options with identical fixtures and correctness gates:

- **Interpreter (current):** baseline, easiest to debug, no generated executable memory.
- **Block translator:** decode guest blocks, translate to a backend-neutral operation IR or ARM64-native block where feasible; must preserve branch, flags, memory-protection and call semantics. Do not commit to native code generation before iOS code-signing/executable-memory constraints are verified.
- **Recompiler/JIT:** only a research option. Verify platform policy, signing, executable-memory availability, instruction-cache coherency, and app-distribution constraints before implementation. A successful desktop JIT does not prove iOS viability.

A translator/recompiler is not automatically faster if translation overhead, block invalidation, or correctness costs dominate. Benchmark steady-state and cold-start separately.

## Decision gates (provisional, to be filled with measurements)

- **Correctness gate:** all supported fixtures match golden checksums; unsupported fixtures fail explicitly.
- **Coverage gate:** publish supported-instruction counts/categories from fixtures, not vague "x86 support."
- **Performance gate:** compare the interpreter to a project-defined minimum sustained guest throughput. Set the minimum only after a first device baseline; do not fabricate a threshold now.
- **Thermal/memory gate:** no runaway allocation, crash, or sustained thermal escalation; document degradation.
- **Execution-strategy gate:** select interpreter expansion, block translation, or recompiler research based on measured data and iOS constraints.

## What is currently possible from this session

Repository source and CI workflow can be audited and benchmark fixtures can be specified/implemented. This session has no connected iPhone instrumentation or device execution access, so **no A14 throughput, memory, battery, or thermal measurements are claimed**. The next device run must be performed by installing a signed benchmark harness on the iPhone 12 mini and collecting the above data.

## Next implementation task

Add a standalone benchmark harness/fixture generator to `ixr-cpu` with golden checksums and timing output, then expose a simple SwiftUI test screen or log export for device runs. Keep this separate from GTA VI files and do not call it game compatibility.

## Runnable harness status (multi-workload increment)

The branch now includes `crates/ixr-cpu/examples/cpu_bench.rs` with six deterministic workloads:

| Fixture | Coverage | Golden result | Guest instructions per invocation |
|---|---|---:|---:|
| `integer_alu` | MOV, ADD, IMUL, XOR | RAX = `0x7E` | 5 |
| `branch_loop_64` | register loop and conditional branch | RAX = 64 | 195 |
| `guest_memory` | bounded guest store/load and arithmetic | RCX = `0x12345679` | 5 |
| `stack_call` | direct CALL/RET and virtual guest stack | RAX = 42 | 4 |
| `sse2_pxor` | XMM register setup and PXOR | low 64 bits = `0xFFFFFFFFFFFFFFFF` | 2 |
| `mixed_alu_branch_memory` | arithmetic, loop/branch, guest store/load | RDX = 10 | 14 |

All six golden results and the unsupported-AVX error behavior are checked in a preflight before any timing starts. Each timed fixture also re-checks its own golden result, performs 100 warm-up invocations, then takes five timed samples (default one second per sample; configurable from 1–10 seconds). The summary reports median, minimum and maximum guest instructions per second. A separate AVX VADDPS probe must return a structured `UnsupportedInstruction` error; it is a correctness/coverage probe and is not included in throughput.

**Measurement boundary:** each invocation creates a fresh bounded `CpuState`; the reported rate includes guest-state allocation/initialization as well as interpretation. It is an end-to-end invocation benchmark, not a steady-state interpreter-only rate. The output reports host OS/architecture, which must be accompanied by the physical device model, iOS build, battery, Low Power Mode, and thermal metadata in an actual A14 report.

A dedicated GitHub Actions workflow now runs package-scoped formatting, ixr-cpu unit tests, example compilation, and a one-second-per-sample execution smoke test. The workflow is configured in the branch, but no completed workflow result is visible yet. The harness is now a multi-path test candidate, but its source has not yet been compiled or run in a confirmed CI result. The six fixture checks, AVX error behavior, and the instruction counts still require automated build/test confirmation before the harness is treated as validated. No iPhone 12 mini/A14 throughput, memory, battery, or thermal measurements are claimed.

### Next steps

1. Run `cargo fmt --check`, `cargo test -p ixr-cpu`, and `cargo check -p ixr-cpu --example cpu_bench` in a Rust CI environment.
2. Fix any fixture or compile failures before collecting performance values.
3. Add an iOS-facing execution/export path and record real device metadata and sustained thermal behavior on the iPhone 12 mini.
4. Only then compare interpreter throughput and decide whether block translation work is justified.
