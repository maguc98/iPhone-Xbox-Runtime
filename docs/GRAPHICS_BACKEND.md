# Graphics Resource Contract

## Scope

The first graphics milestone defines a portable allocation boundary for future
backends. It is intentionally independent of Metal, so the resource model can
be tested on the host and compiled for iOS without requiring a native renderer.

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

## Explicitly not implemented yet

This milestone does not create an `MTLDevice`, `MTLCommandQueue`,
`MTLBuffer`, or `MTLTexture`. There is no native Metal renderer, command
submission, synchronization, render pipeline, shader compiler, DXIL translation,
or test scene yet. The test backend only verifies ownership, accounting and
error behavior; it is not a GPU implementation.

The next graphics milestone is a small Apple-platform Metal adapter that
implements `GraphicsBackend`, followed by command-buffer submission and a
self-authored clear/triangle test scene. The adapter must be validated by
compiling both iOS device and simulator targets, and ultimately by running on
real A14 hardware.
