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
- Adds `DecompressionWorkspace`, which reserves compressed-input and decoded-output capacities together before allocating either buffer.
- Uses fallible buffer reservation and fixed-size slices so codecs cannot grow the supplied output buffer through this interface.
- Rejects input lengths or decoder-reported output lengths that exceed the preallocated capacities, and releases the shared reservation when the workspace is dropped.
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

## Serialized chunk-table record

- Adds the standalone IXCT v1 record for one resource's chunk table.
- The 40-byte little-endian header stores the resource ID, encoded/decoded sizes, and descriptor count.
- Each descriptor is 32 bytes and records encoded offset/size, decoded offset/size, codec tag, and zeroed reserved bytes.
- The parser validates version, reserved fields, exact record length, codec tags, contiguous ranges, and complete encoded/decoded coverage before returning a table.
- Descriptor memory is reserved against the shared MemoryBudget before allocation; parsing does not create an intermediate descriptor vector.
- The writer fills a caller-owned exact-size buffer and does not allocate.

IXCT is embedded in the self-authored IXRP v2 package format. It is still not a parser for GTA VI's native archive format.

## IXRP v2 multi-resource packages

- Uses a 24-byte v2 header with a 64-bit index offset and fixed 40-byte index entries.
- Writes each resource's encoded chunk payload followed by its serialized IXCT v1 table; writes the multi-resource index at the end of the file.
- The v2 reader validates the sequential data layout and bounded index before retaining resource metadata.
- Chunk tables are loaded lazily and charged to the shared MemoryBudget while their serialized bytes are parsed.
- Decoded range reads seek only the encoded chunks intersecting the requested range and decode them into the caller's reusable DecompressionWorkspace.
- The host-side packer processes one bounded chunk at a time, chooses Zlib only when it passes the configured savings threshold, and stores the original chunk otherwise.

IXRP v2 and its codecs are still our own generic runtime package format. They do not establish or parse GTA VI's native archive structure.

## Runtime and iOS bridge

- Runtime can own multiple file-backed IXRP v2 packages and charges the retained package index to its shared `MemoryBudget`.
- Runtime retains a bounded 32-entry LRU of parsed v2 IXCT tables. Table descriptors remain charged to the shared budget and are released on LRU eviction or Runtime stop.
- `read_decoded_resource_range_v2` allocates a fixed workspace sized to the requested resource's maximum chunk sizes and reads only the requested decoded range.
- The temporary decode workspace is released after each operation; cached table descriptors and decoded chunks remain budget-reserved until LRU eviction or Runtime stop.
- v2 decoded ranges share the same budget-accounted LRU chunk cache as v1. Cache keys include package namespace, resource ID, and encoded chunk offset. Cache pressure is non-fatal: missed chunks are read and decoded normally.
- The C ABI exposes v2 package open and decoded-range read functions. The SwiftUI probe builds a tiny two-chunk package and requests a range across the chunk boundary.
- An iOS-only diagnostic can take a decoded BGRA8 range from IXRP v2, upload it to a shared-storage, budgeted Metal texture, read the texture back, and compare every byte. The probe is capped at 512×512 and 1 MiB of pixel data; it uses two explicitly budgeted CPU staging buffers, so this is a verified CPU→Metal upload path, not zero-copy GPU streaming. The SwiftUI V2 Asset Stream probe repeats the upload/readback five times and verifies the reported shared-budget-after-drop value remains stable across passes.
- The v2 Runtime bridge now reuses both parsed IXCT tables (bounded 32-entry LRU) and decoded chunks in the shared LRU. The cache reports actual decode misses, cache hits, and insertions separately.
- CI host tests cover multi-resource v2 reads, repeated decoded-chunk cache hits, cache-capacity eviction, and Runtime stop releasing cached tables and payloads. Physical iPhone execution is still required to validate throughput, frame pacing, memory use and thermal behavior.

## Not implemented

- Concrete codec implementations and format-specific decompression
- Actual Xbox / GTA VI archive format parsing
- Async or concurrent reads from one reader instance
- Content-hash deduplication and production asset manifests
- Zero-copy or asynchronous GPU upload directly from package/decompression buffers; production texture residency and streaming synchronization
- On-device memory-pressure integration

The IXRP prototype is a research package and is not an adapter for the upstream game's actual archive formats.

## Current limits

- The current IXRP index is read into a bounded in-memory map (up to 16 MiB of encoded index bytes); it is not memory-mapped.
- One PackageReader performs seek/read operations sequentially and is not internally synchronized for concurrent access.
- The cache budget counts chunk payload lengths. Hash-map metadata, allocator capacity, source file cache and caller-owned decode buffers need their own accounting.
- IXRP remains a self-authored research package, not the game's native archive format.

## Decompression buffer contract

The generic workspace is codec-neutral. The caller supplies a validated compressed-input capacity and a validated upper bound for decoded output. Their sum is reserved from the shared `MemoryBudget` before either allocation. A decoder callback receives only the valid input prefix and a fixed output slice; its reported output length is checked before a result slice is returned. Reused output buffers are cleared before each decode so stale bytes are not exposed.

A self-authored test fixture verifies the full PackageReader-to-workspace-to-decoder path using a tiny run-length test codec. This validates buffer wiring only; it is not an implementation of BCPack, zlib, XMA or the game's native archive decoder. Codec implementations must not allocate hidden scratch buffers if they are expected to stay within this accounting scheme. Requested-size accounting does not cover allocator capacity slack or full process RSS.
