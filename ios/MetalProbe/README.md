# iOS Metal Probe

This directory contains a small SwiftUI diagnostic app that calls the Rust IXR
C ABI and exercises the Rust-owned Metal backend.

The diagnostic path is:

`SwiftUI → C ABI (ixr-ffi) → ixr-graphics::MetalBackend → Apple Metal`

Press **Start Runtime** first, then press **Metal Render Diagnostic** to execute through the Runtime-owned Metal backend and shared memory budget:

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
