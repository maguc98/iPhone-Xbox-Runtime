# IXR Resource Pipeline — Prototype v1

## Package format

- Magic: IXRP
- Version: 1 (little-endian)
- Header: 16 bytes
- Index entry: 24 bytes (ResourceId u64, offset u64, size u64)
- Payload: raw/uncompressed bytes

## Implemented

- Parses a bounded index and validates offset/length arithmetic.
- Supports caller-buffer range reads, so the in-memory prototype does not need a second full-resource allocation.
- Includes a fixed-capacity LRU chunk cache. Oversized entries are rejected.
- Cache payloads can be charged to a shared `ixr-memory::MemoryBudget` using `ChunkCache::with_budget`.
- LRU eviction, `evict_to`, `clear` and shrinking/replacing entries release the corresponding shared reservations.
- When shared memory is temporarily unavailable, insertion evicts local LRU entries before failing; a failed replacement keeps the original chunk.
- Adds a seekable, file-backed PackageReader over Read + Seek sources.
- File-backed open reads only the header and index; it does not allocate or read the resource payloads.
- File-backed reads seek directly to a resource-relative range and fill a caller-owned buffer.
- The file-backed index is capped at 16 MiB before allocation.
- Rejects duplicate IDs, truncated indexes, payloads outside the file, payload/index overlap, and invalid requested ranges.

## Validation status

Synthetic Cursor-based tests cover small range reads, resource-boundary checks, duplicate IDs, truncated indexes, payload/index overlap, arithmetic overflow, unknown IDs, and the index memory cap.

The file-backed API and shared memory-budget integration are covered by synthetic host tests and iOS target compile checks. CI success does not equal an on-device iPhone test.

## Memory policy

The package payload is never copied wholesale by PackageReader. The caller controls transient read memory through the size of its output buffer. The index still occupies memory, so it has an explicit cap.

Each cache has a local capacity and can also share a global `MemoryBudget` with decoder, renderer and runtime allocations. The counter tracks reserved payload bytes, not all process RSS or allocator overhead. Components should reserve memory before creating large temporary decode buffers. On iPhone 12 mini, start with small chunk sizes and tune from on-device measurements rather than reserving the theoretical maximum RAM.

## Not implemented

- Compression or decompression
- Actual Xbox / GTA VI archive format parsing
- Async or concurrent reads from one reader instance
- GPU upload or Metal resource residency
- On-device memory-pressure integration

The IXRP prototype is a research package and is not an adapter for the upstream game's actual archive formats.

## Current limits

- The current IXRP index is read into a bounded in-memory map (up to 16 MiB of encoded index bytes); it is not memory-mapped.
- One PackageReader performs seek/read operations sequentially and is not internally synchronized for concurrent access.
- The cache budget counts chunk payload lengths. Hash-map metadata, allocator capacity, source file cache and caller-owned decode buffers need their own accounting.
- IXRP remains a self-authored research package, not the game's native archive format.
