# iOS Metal Probe

This directory contains a small SwiftUI diagnostic app that calls the Rust IXR
C ABI and exercises the Rust-owned Metal backend.

The diagnostic path is:

`SwiftUI → C ABI (ixr-ffi) → ixr-graphics::MetalBackend → Apple Metal`

Press **Start Runtime** first, then press **Metal Render Diagnostic** to execute through the Runtime-owned Metal backend and shared memory budget:

The **PE Entry Point** probe creates a small, self-authored AMD64 PE32+ image in
SwiftUI and passes its bytes through the C ABI into `Runtime::load_and_execute_pe32_plus`. Runtime maps
the image, finds the executable section containing the entry-point RVA, and
runs the bounded code span with the Rust x86-64 interpreter. The fixture only
contains `mov eax, 42; ret`; it validates the PE-to-interpreter bridge,
not Windows compatibility or GTA VI execution. Imports are not resolved.

1. Query the exported ABI version and ping value.
2. Create the Rust `MetalBackend`.
3. Render the backend's diagnostic triangle into an offscreen BGRA8 target.
4. Read pixels back and report the device name, sampled pixels, and shared-budget counters.
5. Reserve the render-target payload for the duration of rendering/readback and release it afterward.

## Build integration

The GitHub Actions workflow builds the Rust static library for:

- `aarch64-apple-ios` (physical iOS devices)
- `aarch64-apple-ios-sim` (Apple Silicon simulator)
- `x86_64-apple-ios` (Intel simulator)

The two simulator libraries are combined into a universal archive at
`target/ios-simulator-universal/release/libixr_ffi.a`. The Xcode project uses
SDK-specific library search paths so simulator builds link the universal
archive while device builds link the iOS ARM64 archive.

The workflow compiles and links the app. It does not execute the app on a
physical iPhone, certify runtime correctness on hardware, create a signed IPA,
or demonstrate compatibility with GTA VI.

## CPU feasibility benchmark

With Runtime running, press **CPU Benchmark** in the SwiftUI test screen. The
button calls `ixr_runtime_cpu_benchmark` through the C ABI; the FFI calls the
same `ixr_cpu::benchmark::run_feasibility_benchmark` implementation used by
the Rust CLI. The CLI and iOS test therefore share identical guest instruction
fixtures and golden-result checks.

The benchmark runs six deterministic, self-authored workloads:

- integer ALU (ADD/IMUL)
- conditional branch loop
- bounded guest-memory load/store loop
- direct CALL/RET stack loop
- SSE2 PXOR loop
- mixed arithmetic/branch/memory loop

Each fixture has a golden-result preflight, 100 warm-up invocations, and five
timed samples (one second per sample by default). It reports median, minimum,
and maximum guest instructions per second, plus checksums. The AVX VADDPS
probe is expected to return an explicit `UnsupportedInstruction` error.

The report also records `hw.machine`, iOS version, Low Power Mode, thermal
state before/after, and battery level before/after. Each invocation creates a
fresh bounded guest CPU state, so this remains an end-to-end invocation
measurement rather than pure interpreter-dispatch throughput. The test runs
on a background queue; keep the app in the foreground during the run.

A passing GitHub or Xcode build validates source compilation/linking only.
Only a run installed on the physical iPhone 12 mini supplies A14 measurements.
Simulator or macOS CI numbers are not A14 results, and none of these synthetic
fixtures establish GTA VI compatibility.
