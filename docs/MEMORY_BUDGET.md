# IXR Memory Budget (Draft)

The target device for early experiments is iPhone 12 mini (A14, approximately 4 GB physical RAM). iOS does not provide a stable app-wide promise of a fixed usable RAM amount; actual limits and pressure behavior vary by OS, device state, and workload. The budget must therefore be conservative, configurable, and validated on-device.

## Principles

- Do not preload or decompress an entire resource package.
- Load only required chunks and release transient buffers promptly.
- Account for renderer/Metal allocations as well as CPU-side memory.
- Keep a safety reserve for app UI, runtime overhead, and OS pressure.
- Make cache size adjustable and pressure-aware.
- Measure peak resident memory, not only estimates.

## Categories to track

| Category | Planned tracking |
|---|---|
| Runtime/core | baseline and subsystem overhead |
| Resource cache | cached decoded chunks |
| Decompression | temporary input/output buffers |
| Graphics | textures, buffers, command resources |
| Scene/test data | active data and transient allocations |
| UI/diagnostics | app shell and telemetry |
| Safety reserve | budget intentionally left unused |

## Initial policy

No hard numerical allocation target is finalized yet. First collect baseline measurements from a minimal native app and test workloads; then set device-specific ceilings and verify them under memory pressure.
