# GTA VI iOS asset migration workstream

## Goal

Move only the runtime-required assets into a compact, independently streamable resource package. Keep the iOS application bundle focused on the runtime, platform bridge, shaders, and small metadata. Large game resources should be separate from the IPA and loaded on demand where the platform permits.

## Pipeline

1. **Source inventory** — identify the container, index, codec, alignment, and dependency rules from a documented format specification or authorized sample files. Public RPF9 research now provides a read-only 64-byte header baseline, but third-party notes conflict on key offsets (`0x04`, `0x0C`, `0x10`) and do not provide a complete authoritative TOC specification. See [GTA VI RPF9 research](GTA_VI_RPF9_RESEARCH.md). A native archive adapter is not implemented.
2. **Read-only source access** — expose bounded file ranges; do not unpack every source archive into a second full-size copy.
3. **Chunk normalization** — divide decoded resources into independently addressable chunks so a scene can request only the ranges it needs.
4. **Compression choice** — compare each candidate encoded chunk with its original size. Use zlib only when it reduces total stored bytes; otherwise retain the chunk as Stored. Do not recompress already-compressed texture/audio/video payloads blindly.
5. **Compact package index** — place per-resource chunk descriptors in the versioned IXRP v2 trailing index. Each resource payload is followed by an embedded IXCT v1 table; a host-side packer chooses Zlib only when it saves enough bytes.
6. **Runtime streaming** — the Runtime opens IXRP v2 files through the C ABI, reads only intersecting chunks, decodes into fixed caller-owned buffers, charges package metadata, retained IXCT tables, decoded-cache payloads and temporary workspaces to the shared budget, and releases retained resources on eviction or stop. The Runtime keeps a bounded LRU for parsed v2 tables and reuses the shared decoded-chunk LRU across v1/v2 package paths.
7. **Platform conversion** — transcode only assets that require a mobile-specific representation, preserving a source-to-output manifest so conversion choices are auditable.

## Size and memory policy

- Keep bulk assets out of the IPA; package only the runtime and minimal bootstrap data.
- Prefer selective asset sets and independently addressable chunks over copying an entire game data directory into the app.
- Test chunk sizes in the 64–128 KiB range first on A14; this is an experiment range, not a proven optimum.
- Count metadata and alignment overhead when deciding whether compression is worthwhile.
- Preserve already-compressed data when another compression pass does not make the package smaller.
- Add content-hash deduplication in the packer so identical chunks can share one stored payload.
- Keep source assets immutable and write transformed outputs into a separate package.
- Enforce hard limits on index size, chunk size, decoded output size, and concurrent workspaces.

## Current implementation status

- **Implemented:** bounded IXRP v1 resource reads; stored/zlib chunk decoding; LRU decoded cache; shared memory accounting; standalone IXCT v1 serialization; bounded per-resource adaptive packer; IXRP v2 multi-resource writer and file-backed reader with embedded IXCT tables; Runtime-owned v2 package handles; bounded v2 IXCT metadata LRU; shared decoded-chunk cache for v2 reads; multi-resource sequential-read and cache-pressure host tests; C ABI and SwiftUI on-device probe.
- **Not implemented:** content-hash deduplication; full source-asset manifest and selective game-asset extraction; GTA VI native archive adapter; GTA-specific codecs; game-specific executable/process compatibility or a playable GTA VI build.
- The repository does not currently contain GTA VI source archives or an authorized sample that establishes the game's native container semantics. Therefore no GTA VI archive parser or playable-game result is claimed.

The next coding milestone is validation on the physical A14 device, followed by content-hash deduplication and a source-format adapter based on authorized game assets. IXRP v2 now assembles multiple independently packed resources, embeds their IXCT tables, and exposes selective decoded-range loading through the iOS Runtime bridge.


## Phase 9 update

A synthetic RPF9 header probe now exercises the 64-byte header recognizer through the iOS Rust C ABI. It validates only fixed length and magic and preserves raw bytes. It does not parse an archive TOC or load GTA VI files.
