# Graphics Resource Contract

## Scope

The first graphics milestone defines a portable allocation boundary for future
backends. It is intentionally independent of Metal, so resource accounting can
be tested on the host and the backend can be compiled for iOS.

The public API currently lives in ixr-graphics::resources:

- BufferDescriptor describes a non-zero byte buffer and its intended use.
- TextureDescriptor describes a 2D texture, array length, pixel format and mip count.
- GraphicsBackend is the implementation boundary for buffer and texture allocation.
- GraphicsDevice reserves estimated payload bytes from the shared
  ixr-memory::MemoryBudget before invoking the backend.
- BudgetedBuffer and BudgetedTexture keep the reservation alive for as long as
  the backend resource is owned.

If the budget check fails, the backend is not called. If backend allocation
fails, the temporary reservation is dropped. When the returned resource is
dropped, its backend object is destroyed before its reservation is released.

## Texture size estimate

Texture accounting sums tightly packed pixel payload for every declared mip
level and array slice. All multiplications and additions are checked for
overflow, and zero dimensions or invalid mip counts are rejected.

The currently supported uncompressed formats are R8, RG8, RGBA8, BGRA8,
R16Float, RG16Float, RGBA16Float, R32Float, RG32Float and RGBA32Float.

These estimates are not exact Metal heap or physical GPU memory measurements.
They do not include row alignment, tiling, heap granularity, driver metadata,
multisampling, compression, depth/stencil formats, or other backend-private
allocations. A native backend must account for any additional known allocation
costs before the memory ceiling is treated as a reliable device limit.

## iOS Metal backend

The iOS-only metal_backend module creates a system MTLDevice, an MTLCommandQueue,
native MTLBuffer objects, and 2D/2D-array MTLTexture objects. The persistent
SwiftUI Runtime handle now owns a GraphicsDevice<MetalBackend> that shares the
Runtime's MemoryBudget. The Rust-owned diagnostic reserves the render target's
estimated payload against that same budget until rendering and readback finish. It supports the
uncompressed formats represented by TextureFormat and maps the portable usage
flags to Metal usage flags. Buffers use shared storage mode. Textures currently
also use MTLStorageMode::Shared so the diagnostic path can access pixel data
from the CPU on the Apple GPU target. A production backend should make storage
mode a resource policy rather than forcing every texture to be CPU-visible.

## Diagnostic rendering and pixel transfer

The backend exposes these synchronous diagnostics:

- validate_test_triangle_with_budget runs the same pixel validation while
  holding an RAII reservation for the BGRA8 render target. The SwiftUI probe
  calls it through the persistent Runtime handle and reports budget limit,
  used-before, peak and used-after counters. The reservation is released after
  readback, including error paths.

- submit_empty_command_buffer commits an empty command buffer and waits for
  completion. This validates command submission only.
- render_test_triangle(width, height) creates an offscreen BGRA8 render target,
  compiles the self-authored MSL shader in shaders/test_triangle.metal, clears
  the target, draws a three-vertex interpolated-color triangle and waits for
  completion.
- MetalTexture::upload_bgra8_pixels copies tightly packed row-major BGRA8 bytes
  into mip level zero. The input must contain exactly width * height * 4 bytes.
- MetalTexture::read_bgra8_pixels copies mip level zero into a tightly packed
  CPU vector. The current API supports only non-array BGRA8 textures.
- render_test_triangle_and_readback combines rendering with CPU readback and
  caps the readback allocation at 16 MiB.
- validate_test_triangle samples the top-left clear pixel and center pixel and
  reports success only when the two samples differ.

The GPU command buffer is waited before the triangle path reads pixels. Callers
using read_bgra8_pixels after their own GPU work must provide equivalent
synchronization; get_bytes itself does not wait for outstanding GPU commands.

This is a pipeline diagnostic rather than a production renderer. Shader
compilation currently occurs for each test render. A production path should
cache shader libraries and render pipeline states, use an explicit storage
policy, and account all native resources against the shared memory budget.

## Validation boundary and remaining work

GitHub Actions compiles the Metal backend for iOS ARM64 and iOS Simulator, but
these jobs do not execute Metal commands or verify rendered pixels. The
upload/readback and pixel-comparison methods are implemented as device-side
diagnostics; they still require execution on an actual Apple GPU, preferably
the target A14 device, before they can be considered runtime-validated.

Not implemented yet:

- Execute the SwiftUI device diagnostic on a physical iPhone 12 mini and
  capture the sampled pixels and shared-budget counters. The harness is
  implemented, but hardware execution is still pending.
- UIKit/CAMetalLayer drawable acquisition and on-screen presentation.
- Texture arrays, other pixel formats, mip-level transfer and GPU-only
  private-resource staging/blit readback.
- Persistent shader-library and pipeline caches.
- DXIL-to-MSL or any game shader translation.
- Production render graph, synchronization policy, and GPU resource lifetime
  integration with the shared memory budget.
- A14 feature mapping, frame-time, memory and sustained thermal measurements.

The next graphics milestone is to build a minimal iOS app/test shell that runs
the diagnostic on A14, logs the corner/center pixel values and optionally
presents the offscreen result. Then prototype a shader IR-to-MSL path using
only self-authored shaders. A target compile check is not a substitute for a
real-device GPU test.
