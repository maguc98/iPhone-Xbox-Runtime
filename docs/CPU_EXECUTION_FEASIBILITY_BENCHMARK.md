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

## Runnable harness status (first increment)

The branch now includes `crates/ixr-cpu/examples/cpu_bench.rs`, a portable CLI harness for the first deterministic Integer ALU fixture. It performs a golden RAX correctness check before timing, warms up 10,000 executions, then runs for a configurable 1–120 second interval (default 5 seconds) and prints instruction throughput and checksum. The fixture is intentionally narrow and does **not** yet cover branches, guest memory, stack/call, SSE2, mixed workloads, unsupported-instruction probes, thermal sampling, or iOS result export. No compile/test or device run is claimed from this session.

Next: build/test the example in CI or a Rust environment, add the remaining fixtures, then expose the harness through the iOS app and capture A14 results.
