# IXR Resource Pipeline — Prototype v1

## Package format
- Magic: `IXRP`
- Version: 1 (little-endian)
- Header: 16 bytes
- Index entry: 24 bytes (`ResourceId u64, offset u64, size u64`)
- Payload: raw/uncompressed bytes

## Prototype behavior
- Parses a bounded index and validates offset/length arithmetic.
- Supports caller-buffer range reads, so large assets do not need to be loaded in full.
- Includes a fixed-capacity LRU chunk cache. Oversized entries are rejected.
- No compression, file-backed streaming, async I/O, or GPU upload in this milestone.

## Memory policy
The cache capacity is explicit. Cache entries are the only memory owned by the cache; the caller controls read-buffer allocation. On iPhone 12 mini, start with small chunk sizes and tune from device measurements rather than reserving the theoretical maximum RAM.

## Next steps
1. Connect cache capacity to `ixr-memory::MemoryBudget`.
2. Add file-backed range reads and package validation against real file length.
3. Add a chunk table and optional decompression abstraction.
4. Stress-test random access, duplicate IDs, malformed headers and cache pressure.
