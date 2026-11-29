# GTA VI RPF9 research ledger

## Purpose and scope

This document records public, third-party RPF9 format observations to guide a clean-room compatibility study. It is an evidence ledger, not a complete specification. We have not inspected a GTA VI retail archive in this repository, and we do not have a Rockstar-published RPF9 specification or an authorized RPF9 fixture checked into this project.

The current `ixr-loader::rpf9` code is deliberately limited to recognizing the 64-byte header and preserving its raw bytes. It does not parse the table of contents (TOC), derive payload offsets, decrypt data, recover keys, or decode proprietary assets.

## Public observations

The following facts are reported by public reverse-engineering projects and must be treated as third-party measurements, not official Rockstar documentation:

- RPF9 is associated with GTA VI Xbox Series X|S archives. Public projects report the first four bytes as `39 46 50 52` (the byte order commonly displayed as `9FPR`, corresponding to the logical `RPF9` magic).
- Public notes describe a 64-byte header followed by a TOC region. Multiple reports describe the TOC bytes as high-entropy/encrypted and do not provide a working, independently verified TOC decoder.
- Public RPF9 analysis reports data areas containing a mixture of zlib streams, nested RPF9 containers and other typed payloads. It also reports texture stores with the `.ttpf` extension.
- A separate public RAGE viewer reports support for viewing RPF9 archives, TTPF textures and certain audio/shader resources on Windows x64. Its GTA VI support is described as experimental and read-only, and its stated RPF9 approach does not decrypt or reconstruct the TOC.

Sources:

1. [JoshRob297/rpf9-research — README](https://github.com/JoshRob297/rpf9-research/blob/main/README.md)
2. [JoshRob297/rpf9-research — RPF9 analysis](https://github.com/JoshRob297/rpf9-research/blob/main/docs/RPF9.md)
3. [JoshRob297/rpf9-research — methodology](https://github.com/JoshRob297/rpf9-research/blob/main/METHODOLOGY.md)
4. [nullbrik/RageForge — RPF9 format notes](https://github.com/nullbrik/RageForge/blob/main/docs/RPF9.md)
5. [nullbrik/RageForge — project README](https://github.com/nullbrik/RageForge/blob/main/README.md)

## Header evidence ledger

The public notes describe the following 64-byte header positions. The table intentionally preserves disagreements instead of choosing one interpretation.

| Byte offset | Publicly reported observation | Confidence / issue |
|---|---|---|
| `0x00..0x03` | Magic bytes `39 46 50 52` | Reported consistently by both public RPF9 research projects. |
| `0x04..0x07` | TOC boundary-related value | **Conflicting description:** one source treats it as an end offset measured from the archive start; another describes it as the TOC byte length after the 64-byte header. These differ by the header size unless a source-specific convention is clarified. |
| `0x08..0x0B` | Internal TOC boundary / entry-region-related value | Public notes offer different structural interpretations; not implemented. |
| `0x0C..0x0F` | **Conflicting description:** one source labels it as a decompressed name-table size; another reports a trailer-length value locating bytes at the end of the archive. Do not use it to seek. |
| `0x10..0x17` | **Conflicting description:** reported as a TOC hash/check value by one source and as a per-archive identifier or salt candidate by another. The byte order and semantic role are not settled across sources. |
| `0x18..0x1B` | Constant reported as `0x00047A00` in examined samples | Observed in the referenced sample sets; meaning unknown. |
| `0x1C..0x1F` | Constant reported as `0x00000150` in examined samples | Observed in the referenced sample sets; meaning unknown. |
| `0x20..0x23` | Small values / subfields that vary | Candidate version or layout selector; exact semantics not established. |
| `0x24..0x27` | Candidate entry count | One report calls this a hypothesis; another confirms correspondence on a limited set of complete small containers. Not safe as a universal invariant yet. |
| `0x28..0x2B` | Key/build/archive tag candidate | Meaning undetermined. No key material is inferred or handled by this project. |
| `0x2C..0x2F` | Flags / low-byte variant | A public report correlates values with different TOC-entry strides in its sample set. The relation is not adopted as a general parser rule here. |
| `0x30..0x33` | Constant `16` | Reported as a 16-byte alignment/block unit in examined headers. |
| `0x34..0x3F` | Zero / reserved region | Reported as zero in examined samples. |

### Important unresolved conflicts

Two disagreements materially affect a correct parser:

1. **TOC boundary semantics at `0x04`.** The public descriptions disagree about whether the stored number is the TOC length or the absolute end offset. A parser that guesses incorrectly will seek into the wrong region.
2. **Field `0x0C`.** The public descriptions disagree about whether it describes a name-table size or an end-of-file trailer length. These interpretations imply entirely different container layouts.

The current raw-header inspector therefore returns preserved bytes and generic raw integer reads only. It does not expose guessed field names or automatically calculate a data start.

## Conservative region inventory contract

The runtime now exposes a deliberately limited region inventory based only on
physical file length:

| Region | Range | Classification |
|---|---|---|
| Fixed header | `[0, 64)` | Known fixed-size RPF9 header |
| Opaque remainder | `[64, file_size)` | Unclassified bytes; may contain TOC, payloads, trailers, or other structures |

For a file whose size is exactly 64 bytes, the opaque remainder is empty. Files
smaller than 64 bytes are rejected by the inventory API.

This inventory is **not** a semantic archive map. It does not claim that the
opaque remainder begins with the TOC, does not derive a TOC end, and does not
identify a payload start. The conflicting public interpretations of header
fields at `0x04` and `0x0C` remain unresolved. The same conservative result is
available through the iOS C ABI and is shown alongside the raw-header report.

Tests cover a file exactly one header long, a larger file, a truncated file,
and checked end-offset arithmetic. Until a reproducible permitted fixture
settles the disputed fields, the opaque remainder must stay unclassified.

## Sample-free development track

A local RPF/RPF9 archive is not currently available to the project owner. This
is not a blocker for the UI, file-selection, report-export, bounds-checking,
and synthetic-fixture regression work. It is a blocker for making new claims
about real archive field semantics or resource layout.

The iOS inspector now includes a clearly labeled **Synthetic Test** action. It
uses an in-memory 64-byte header with invented test values and a simulated
4096-byte file size. Its report explicitly identifies the source as synthetic;
it must never be cited as evidence about a real GTA VI archive. The action is
intended to validate report formatting, region-map display, and ShareLink export
without requiring a game archive.

Sample-free tasks that can proceed:

- Verify file-picker cancellation and error handling.
- Test empty, truncated, invalid-magic, header-only, and larger synthetic inputs.
- Verify raw-header formatting and checked region boundaries.
- Verify report sharing and file-name/source labels.
- Keep parser hypotheses documented separately from synthetic test values.

Tasks still gated on a permitted real sample or reproducible public fixture:
- Confirm header field meanings and cross-file relationships.
- Determine semantic TOC/payload/trailer boundaries.
- Validate any payload/resource signatures against real data.

### Bounded signature inventory (sample-free heuristic)

The loader crate now contains an opt-in scanner over caller-provided reads of
the opaque post-header range. It reports offsets matching the four RPF9 magic
bytes and two-byte zlib CMF/FLG structural checks. The scanner reads in bounded
chunks, includes three-byte look-ahead so markers crossing chunk boundaries
are not missed, and enforces configurable byte, chunk-size and candidate caps.

These are heuristic candidates only. A magic hit is not proof of a nested
archive boundary; a zlib header check does not validate a complete stream.
The scanner does not infer TOC structure, resource extent, compression state,
or payload semantics. Its Runtime C ABI is integrated into the iOS probe,
which displays candidate offsets and heuristic type labels.

## Resource and rendering implications

Public RPF9 research reports zlib streams and nested containers in the data area, while public viewer notes report TTPF texture stores and Xbox-oriented texture decoding paths such as BC formats and BCPack. These are useful leads for designing future format-specific modules, but they do not mean our existing IXRP zlib codec can decode all GTA VI resources.

Our current IXRP v2/IXCT format is self-authored and generic. It is only a runtime test package. It is not RPF9, does not represent the GTA VI archive layout, and must not be presented as a GTA VI asset adapter.

Potential later modules, each requiring independently verified fixtures:

1. **RPF9 header validation** — magic, fixed header size, raw field capture and checked file bounds.
2. **Conservative region inventory** — implemented as a fixed header plus one opaque remainder; it does not infer TOC or payload boundaries.
3. **Semantic TOC / payload region map** — still gated on permitted samples that resolve the conflicting field interpretations; until then, unknown ranges remain opaque.
4. **Payload signature inventory** — identify only signatures supported by reproducible evidence.
5. **Resource-family readers** — separate modules for each confirmed family rather than assuming one universal codec.
6. **Texture conversion** — confirm TTPF layout, detiling, mip metadata and block formats independently before attempting an iOS Metal upload path.

## Implementation status in this repository

- **Implemented:** `ixr-loader::rpf9::Rpf9Header` checks that at least 64 bytes are available, validates the four-byte RPF9 magic, preserves all 64 raw header bytes and offers bounds-checked raw little-endian reads.
- **Implemented:** `Rpf9RegionMap` marks `[0, 64)` as the fixed header and `[64, file_size)` as an opaque, unclassified remainder; the same inventory is exposed through the iOS C ABI and displayed in the file report.
- **Not implemented:** semantic TOC/payload boundaries, TOC parsing or decryption, key recovery, trailer parsing, archive entry enumeration, nested-archive traversal, TTPF parsing, BCPack decoding, texture detiling, GTA VI shader translation, or game execution.
- **Required before expanding the parser:** a legally accessible sample or a reproducible public fixture with its provenance and expected field interpretations. Every new field interpretation must be backed by a fixture and a test. Unknown values remain unknown.

## Safety and provenance rules

- Keep any game installation and its files user-supplied and read-only.
- Do not add game binaries, copyrighted asset payloads, extracted full asset indexes, keys or decrypted TOC contents to this repository.
- Do not infer RPF9 fields from RPF7/RPF8 documentation. Earlier RAGE formats are comparison material only.
- Do not copy code from third-party projects into this repository. Record format observations with attribution and write independent implementations against documented behavior.
- Keep a transcript and sample hash for every future measurement; retain negative results and unresolved hypotheses alongside successful observations.
