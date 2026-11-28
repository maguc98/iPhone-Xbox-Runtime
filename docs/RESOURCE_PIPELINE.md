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
- Adds a seekable, file-backed PackageReader over Read + Seek sources.
- File-backed open reads only the header and index; it does not allocate or read the resource payloads.
- File-backed reads seek directly to a resource-relative range and fill a caller-owned buffer.
- The file-backed index is capped at 16 MiB before allocation.
- Rejects duplicate IDs, truncated indexes, payloads outside the file, payload/index overlap, and invalid requested ranges.

## Validation status

Synthetic Cursor-based tests cover small range reads, resource-boundary checks, duplicate IDs, truncated indexes, payload/index overlap, arithmetic overflow, unknown IDs, and the index memory cap.

The file-backed API can open a std::fs::File, but CI verification of this change is still pending. A successful CI compile/test does not equal an on-device iPhone test.

## Memory policy

The package payload is never copied wholesale by PackageReader. The caller controls transient read memory through the size of its output buffer. The index still occupies memory, so it has an explicit cap.

The LRU cache has its own fixed capacity today; global accounting through ixr-memory is the next integration step. On iPhone 12 mini, start with small chunk sizes and tune from on-device measurements rather than reserving the theoretical maximum RAM.

## Not implemented

- Compression or decompression
- Actual Xbox / GTA VI archive format parsing
- Async or concurrent reads from one reader instance
- GPU upload or Metal resource residency
- On-device memory-pressure integration

The IXRP prototype is a research package and is not an adapter for the upstream game's actual archive formats.
