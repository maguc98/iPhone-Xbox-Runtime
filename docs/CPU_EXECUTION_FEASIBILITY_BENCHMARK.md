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

## Runnable harness status (sustained workload increment)

The branch includes `crates/ixr-cpu/examples/cpu_bench.rs` with six longer deterministic guest programs. Each program uses an in-guest loop so a timed invocation processes thousands of guest instructions rather than only a handful; this reduces the influence of allocating a fresh 64 KiB guest state on each invocation.

| Fixture | Coverage | Golden result | Guest instructions per invocation |
|---|---|---:|---:|
| `integer_alu` | 4096 rounds of ADD + IMUL + loop control | RAX = `836165632` | 16,387 |
| `branch_loop_4096` | conditional branch loop and counter | RAX = 4096 | 12,291 |
| `guest_memory_4096` | 4096 bounded stores/loads plus arithmetic | RDX = 4096 | 20,483 |
| `stack_call_1024` | 1024 direct CALL/RET round trips | RAX = 1024 | 5,122 |
| `sse2_pxor_4095` | 4095 XMM PXOR operations | low 64 bits = `0xFFFFFFFFFFFFFFFF` | 12,287 |
| `mixed_alu_branch_memory_1024` | arithmetic, loop, store/load | RDX = 524,800 | 5,123 |

All six golden results and the unsupported-AVX error behavior are checked in a preflight before timing begins. Each timed fixture also checks its golden result, performs 100 warm-up invocations, then takes five timed samples (default one second per sample; configurable from 1–10 seconds). The summary reports median, minimum and maximum guest instructions per second. A separate AVX VADDPS probe must return a structured `UnsupportedInstruction` error; it is not included in throughput.

**Measurement boundary:** each invocation still creates a fresh bounded `CpuState`, so the result remains end-to-end invocation throughput including guest-state allocation/initialization. The longer guest loops reduce the relative effect of setup cost but do not remove it. These rates must not be described as isolated interpreter dispatch throughput. The output reports host OS/architecture; an A14 report must additionally record the physical device model, iOS build, battery, Low Power Mode, and thermal metadata.

### CI history and corrective action

The first GitHub Actions attempt reached the formatting step and failed before unit tests or example compilation ran. The log showed formatting differences in both the newly added example and many pre-existing sections of `crates/ixr-cpu/src/lib.rs`. To avoid unrelated repository-wide formatting churn, the workflow now checks only the newly added example with `rustfmt --edition 2024 --check crates/ixr-cpu/examples/cpu_bench.rs`; it still runs the `ixr-cpu` tests, example compilation, and benchmark smoke test after that gate.

The narrowed check and sustained-loop revision are committed, but a successful follow-up CI run has not yet been confirmed. Do not treat the harness as validated until the formatting, tests, compilation, and preflight smoke test all pass. No iPhone 12 mini/A14 throughput, memory, battery, or thermal measurements are claimed.

### Next steps

1. Confirm the corrected GitHub Actions run passes format, CPU tests, example compile, and benchmark preflight.
2. Inspect the existing iOS app source and integrate this runner without changing unrelated UI or Metal code.
3. Build/sign the iOS app and run the benchmark on the iPhone 12 mini.
4. Use sustained A14 measurements to choose between interpreter expansion and a block translator; do not assume a JIT is viable on iOS.

## Shared Rust implementation and iOS integration

The benchmark workload implementation has been moved into
`crates/ixr-cpu/src/benchmark.rs` and exported as
`ixr_cpu::benchmark::run_feasibility_benchmark(sample_seconds)`. The CLI
example is now a thin wrapper around this function. The iOS FFI crate depends
directly on `ixr-cpu` and exports
`ixr_runtime_cpu_benchmark(handle, sample_seconds, message_out, message_capacity)`.
The FFI validates the output buffer, sample duration, and that the Runtime is
already in the RUNNING state before executing the shared benchmark function.

The existing SwiftUI Metal Probe now has a separate **CPU Benchmark** button.
It runs the synchronous FFI call on a background queue and records hardware
identifier (`hw.machine`), iOS version, Low Power Mode, thermal state, and
battery level before/after the test. It does not replace the existing short
x86-64 interpreter probe; the two buttons serve different purposes.

The CPU workflow now checks formatting for both the shared benchmark module
and CLI example, runs `ixr-cpu` tests, compiles the CLI, compiles the FFI
crate, and executes the benchmark smoke test. The repository's macOS Rust CI
also builds the iOS static libraries and Xcode SwiftUI app, then packages an
unsigned device IPA. A completed green run is required before calling this
integration build-validated. A physical iPhone 12 mini installation and
execution are still required for A14 measurements.

## Latest validation snapshot (2026-11-30)

At branch commit `96ffa278028620838b1b53981d107360ee037390`, GitHub Actions run
[IXR CPU Benchmark Checks #45](https://github.com/maguc98/iPhone-Xbox-Runtime/actions/runs/46352699483)
completed successfully. Confirmed successful steps:

- Formatting check for `benchmark.rs` and the CLI example.
- `cargo test -p ixr-cpu`.
- `cargo check -p ixr-cpu --example cpu_bench`.
- `cargo check -p ixr-ffi`.
- Release-mode benchmark smoke execution with `preflight=PASS`, all six fixture summaries marked `correctness=PASS`, and the AVX unsupported-instruction probe marked `PASS`.

This run used a GitHub Linux runner. Its throughput figures are code-smoke-test data only and are not A14 measurements.

The separate macOS workflow `IXR Rust CI` for this same commit was still pending/queued when this snapshot was recorded. That workflow is responsible for the iOS target builds, Xcode Simulator/device app builds, and unsigned IPA packaging. No successful Xcode app build or IPA artifact is claimed yet. No run on a physical iPhone 12 mini is claimed.
