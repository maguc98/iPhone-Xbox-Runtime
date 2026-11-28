# Graphics Resource Contract

## Scope

The first graphics milestone defines a portable allocation boundary for future
backends. It is intentionally independent of Metal, so resource accounting can
be tested on the host and the backend can be compiled for iOS.

The public API currently lives in `ixr-graphics::resources`:

- `BufferDescriptor` describes a non-zero byte buffer and its intended use.
- `TextureDescriptor` describes a 2D texture, array length, pixel format and
  mip count.
- `GraphicsBackend` is the implementation boundary for buffer and texture
  allocation.
- `GraphicsDevice` reserves estimated payload bytes from the shared
  `ixr-memory::MemoryBudget` before invoking the backend.
- `BudgetedBuffer` and `BudgetedTexture` keep the reservation alive for as
  long as the backend resource is owned.

If the budget check fails, the backend is not called. If backend allocation
fails, the temporary reservation is dropped. When the returned resource is
dropped, its backend object is destroyed before its reservation is released.

## Texture size estimate

Texture accounting sums tightly packed pixel payload for every declared mip
level and array slice. All multiplications and additions are checked for
overflow, and zero dimensions or invalid mip counts are rejected.

The currently supported uncompressed formats are R8, RG8, RGBA8, BGRA8,
R16Float, RG16Float, RGBA16Float, R32Float, RG32Float and RGBA32Float.

These estimates are **not exact Metal heap or physical GPU memory measurements**.
They do not include row alignment, tiling, heap granularity, driver metadata,
multisampling, compression, depth/stencil formats, or other backend-private
allocations. A native backend must account for any additional known allocation
costs before the memory ceiling is treated as a reliable device limit.

## iOS Metal backend

The iOS-only `metal_backend` module creates a system `MTLDevice`, an
`MTLCommandQueue`, native `MTLBuffer` objects, and 2D/2D-array `MTLTexture`
objects. It supports the uncompressed formats represented by `TextureFormat`
and maps the portable usage flags to Metal usage flags. Buffers use shared
storage mode.

The backend exposes two synchronous diagnostics:

- `submit_empty_command_buffer` commits an empty command buffer and waits for
  completion. This validates command submission only.
- `render_test_triangle(width, height)` creates an offscreen BGRA8 render
  target, compiles the self-authored MSL source in
  `shaders/test_triangle.metal`, clears the target to a dark color, draws a
  three-vertex interpolated-color triangle, submits the command buffer, and
  waits for completion. It returns a `MetalTexture` exposing the native
  texture handle.

The triangle uses `vertex_id` and does not require a vertex buffer. This is a
pipeline/encoder smoke test, not a production renderer. Shader compilation is
performed each time the diagnostic method is called; a production path should
cache shader libraries and render pipeline states.

## Validation boundary and remaining work

The GitHub Actions iOS ARM64 and iOS Simulator jobs compile the Metal backend,
but their success does **not** execute Metal commands or verify the rendered
pixels. The triangle path still requires execution on an actual Apple GPU,
preferably the target A14 device, before it can be considered runtime-validated.

Not implemented yet:

- UIKit/CAMetalLayer drawable acquisition and on-screen presentation.
- Texture upload/readback and pixel-level assertions.
- Persistent shader-library and pipeline caches.
- DXIL-to-MSL or any game shader translation.
- Production render graph, synchronization policy, and GPU resource lifetime
  integration with the shared memory budget. In particular, the diagnostic
  offscreen texture is currently allocated directly by the backend.
- A14 feature mapping, frame-time, memory, and sustained thermal measurements.

The next graphics milestone is to add texture upload/readback validation and a
stable drawable presentation path, then prototype a shader IR-to-MSL path using
only self-authored shaders. The native path must ultimately run on real A14
hardware; a target compile check is not a substitute for that test.
