# A14 Field Diagnostics

## Purpose

This phase adds two on-device diagnostics to the IXR Metal Probe app so field reports can include device conditions and repeated Runtime teardown behavior. It does not add a Windows compatibility layer, Wine, FEX, DXMT, or GTA VI execution.

## New controls

### Device Snapshot

Captures a timestamped report containing:

- Hardware identifier and iOS version
- Reported physical-memory capacity
- IXR app-process resident memory
- Thermal state and Low Power Mode
- Battery level and charging state
- Current IXR Runtime state

The resident-memory value is for this app process only. It is not a measurement of all system memory or the OS jetsam limit.

### Runtime Lifecycle ×3

Runs three fresh Runtime cycles in the foreground:

1. Create a new IXR Runtime handle.
2. Bootstrap and initialize the iOS Metal backend.
3. Stop the Runtime.
4. Check whether Runtime-owned memory-budget reservations returned to zero.
5. Destroy the handle and sample app-process resident memory.

A cycle passes only when Runtime start succeeds, stop succeeds, and the reported post-stop budget is zero. The overall test passes only when all three cycles pass.

## Suggested A14 field-test order

1. Install the newly built, signed IPA on the target iPhone.
2. Run **Device Snapshot** before starting Runtime and export the report.
3. With Runtime stopped, run **Runtime Lifecycle ×3** and export the complete report.
4. Start Runtime and run the existing Metal, cache, streaming, x86-64, PE32+, and GPU resource probes.
5. For RPF9, use **RPF9 Runtime File** and select a lawfully accessible, user-provided archive. The reader currently validates the 64-byte header, reads bounded opaque bytes, and inventories candidate signatures; it does not parse the TOC, decrypt, or decode game assets.
6. Run **Device Snapshot** again after the tests to compare thermal and memory conditions.

Keep the app in the foreground during tests. Do not run the CPU benchmark while charging or while another heavy workload is active if you want comparable measurements.

## Interpretation limits

- A successful build is not a device test.
- Lifecycle PASS verifies only the current IXR bootstrap/Metal start-stop path and its owned budget accounting.
- Three cycles are a smoke/stability check, not a long-duration soak test.
- Resident-memory deltas are noisy and may be affected by allocator caching and iOS memory management.
- The current x86-64 and PE32+ probes execute self-authored fixtures, not Windows system binaries or GTA VI code.
- These diagnostics do not establish Madeira, FEX, Wine, JIT, D3D12, or GTA VI compatibility.
