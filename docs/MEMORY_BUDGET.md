# IXR Memory Budget

The first hardware target is iPhone 12 mini (A14, approximately 4 GB physical RAM). iOS does not promise a stable amount of memory to an individual app; available headroom changes with OS version, device state and workload. All limits therefore remain configurable and must be validated on the device.

## Implemented accounting primitives

- `ixr-memory::MemoryBudget` is a cloneable, thread-safe budget. Clones share one atomic live counter and peak counter.
- `try_reserve(bytes)` returns an RAII reservation. Dropping the reservation releases its bytes.
- Reservations can be resized. Growth is atomic and fails without changing the old reservation; shrinking releases the difference immediately.
- The budget reports limit, currently reserved bytes, peak reserved bytes and remaining bytes.
- `ChunkCache::with_budget` makes cached payload bytes consume the same shared budget as other runtime subsystems.
- Cache insertion evicts least-recently-used local entries to satisfy both its own capacity and the shared budget. Failed replacement preserves the previous chunk.
- `clear` and `evict_to` explicitly release cache reservations.
- `ixr-resource::DecompressionWorkspace` reserves compressed-input and decoded-output capacities together before allocating either buffer. It uses fallible reserve calls and releases the complete reservation when the workspace is dropped.
- `ixr-memory::GuestMemory` reserves each guest region's byte count plus one byte of page-protection metadata per 4 KiB page. The metadata is charged to the same shared budget and released with its region.
- Guest pages default to read/write and non-executable. PE headers and sections receive rights from their characteristics; CPU data reads/writes and instruction fetches are checked separately. Write+execute page combinations are rejected.
- A decoder receives an immutable input slice and a fixed-size mutable output slice. Input lengths larger than the input capacity and reported output lengths larger than the output capacity are rejected.

Guest page permissions are enforced by the Rust guest-memory/interpreter layer; they are not host Mach virtual-memory mappings or a claim that iOS enforces these flags on native pages. Accounting covers requested buffer sizes and page metadata represented by live reservations, not all process memory, allocator metadata, any allocator capacity slack, framework allocations or OS memory. The codec callback must not allocate hidden scratch/output buffers outside this workspace if those allocations are to be accounted for. Components must reserve before allocating large transient buffers if those allocations are to be included.

## Categories to account for

| Category | Planned owner |
|---|---|
| Runtime/core | Runtime subsystem reservations |
| Guest virtual memory | `GuestAddressSpace` image/code/data/stack regions plus per-page protection metadata |
| Resource cache | `ixr-resource::ChunkCache` shared budget |
| Decompression | `DecompressionWorkspace` input/output reservation |
| Graphics | Metal texture/buffer reservations |
| Scene/test data | Active workload reservations |
| UI/diagnostics | App-side telemetry and safety allowance |
| Safety reserve | Kept outside the runtime's allocatable budget |

## Policy

Do not set the final A14 byte ceiling from the device's advertised RAM alone. First measure the app's idle baseline and its peak resident size on-device, then set a conservative runtime budget below observed termination pressure. Keep a configurable safety reserve for SwiftUI, framework overhead and the OS.

The shared counter is an accounting mechanism, not a guarantee against iOS memory termination. Device telemetry and pressure callbacks remain necessary.
