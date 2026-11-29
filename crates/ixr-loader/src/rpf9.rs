//! Read-only identification and raw inspection of GTA VI RPF9 headers.
//!
//! This module intentionally does not interpret the encrypted table of
//! contents, derive file offsets, recover keys, or decode game assets. Public
//! reverse-engineering notes disagree on the meaning of several header fields;
//! callers must keep those values raw until they are validated against
//! reproducible, lawfully accessible samples.

use core::fmt;

pub const RPF9_HEADER_SIZE: usize = 64;
pub const RPF9_MAGIC: [u8; 4] = [0x39, 0x46, 0x50, 0x52];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rpf9HeaderError {
    HeaderTooShort { actual: usize },
    InvalidMagic { actual: [u8; 4] },
}

impl fmt::Display for Rpf9HeaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HeaderTooShort { actual } => write!(
                f,
                "RPF9 header is truncated: expected {RPF9_HEADER_SIZE} bytes, received {actual}"
            ),
            Self::InvalidMagic { actual } => write!(
                f,
                "invalid RPF9 magic: {:02X} {:02X} {:02X} {:02X}",
                actual[0], actual[1], actual[2], actual[3]
            ),
        }
    }
}

impl std::error::Error for Rpf9HeaderError {}

/// The first 64 bytes of an RPF9 archive, preserved exactly as supplied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rpf9Header {
    bytes: [u8; RPF9_HEADER_SIZE],
}

impl Rpf9Header {
    /// Validates only the fixed header length and four-byte RPF9 magic.
    /// Additional bytes in `input` are ignored.
    pub fn parse(input: &[u8]) -> Result<Self, Rpf9HeaderError> {
        if input.len() < RPF9_HEADER_SIZE {
            return Err(Rpf9HeaderError::HeaderTooShort { actual: input.len() });
        }

        let actual = [input[0], input[1], input[2], input[3]];
        if actual != RPF9_MAGIC {
            return Err(Rpf9HeaderError::InvalidMagic { actual });
        }

        let mut bytes = [0u8; RPF9_HEADER_SIZE];
        bytes.copy_from_slice(&input[..RPF9_HEADER_SIZE]);
        Ok(Self { bytes })
    }

    pub fn magic(&self) -> [u8; 4] {
        [self.bytes[0], self.bytes[1], self.bytes[2], self.bytes[3]]
    }

    /// Returns the preserved header bytes without assigning field semantics.
    pub fn as_bytes(&self) -> &[u8; RPF9_HEADER_SIZE] {
        &self.bytes
    }

    /// Reads four bytes as little-endian at the requested byte offset.
    ///
    /// This is a raw inspection helper, not a claim that the offset is a
    /// documented u32 field. It returns None when the read would leave the
    /// 64-byte header.
    pub fn raw_u32_le(&self, byte_offset: usize) -> Option<u32> {
        let end = byte_offset.checked_add(4)?;
        let bytes: [u8; 4] = self.bytes.get(byte_offset..end)?.try_into().ok()?;
        Some(u32::from_le_bytes(bytes))
    }

    /// Reads eight bytes as little-endian at the requested byte offset.
    ///
    /// Endianness and semantics of individual RPF9 header fields are not
    /// normalized here; use this only as a raw view of the encoded bytes.
    pub fn raw_u64_le(&self, byte_offset: usize) -> Option<u64> {
        let end = byte_offset.checked_add(8)?;
        let bytes: [u8; 8] = self.bytes.get(byte_offset..end)?.try_into().ok()?;
        Some(u64::from_le_bytes(bytes))
    }
}

/// A file region whose byte range is established without interpreting
/// any disputed RPF9 header field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rpf9RegionKind {
    /// The fixed 64-byte header at the beginning of the archive.
    FixedHeader,
    /// Bytes after the header. This may include TOC, payloads, trailers, or
    /// other structures; this module deliberately does not classify them.
    OpaqueRemainder,
}

/// A half-open byte range: [offset, offset + length).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rpf9Region {
    pub kind: Rpf9RegionKind,
    pub offset: u64,
    pub length: u64,
}

impl Rpf9Region {
    /// Returns the exclusive end offset, or None if the range overflows u64.
    pub fn end_offset(&self) -> Option<u64> {
        self.offset.checked_add(self.length)
    }
}

/// Errors produced while inventorying the only currently established region
/// boundary: the fixed RPF9 header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rpf9RegionMapError {
    FileSmallerThanHeader { file_size: u64 },
}

impl fmt::Display for Rpf9RegionMapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FileSmallerThanHeader { file_size } => write!(
                f,
                "RPF9 archive is smaller than the fixed header: expected at least {RPF9_HEADER_SIZE} bytes, received {file_size}"
            ),
        }
    }
}

impl std::error::Error for Rpf9RegionMapError {}

/// Conservative archive region inventory.
///
/// Only the fixed header boundary is represented as known. Every remaining
/// byte is kept as one opaque range until TOC boundary semantics are backed
/// by a reproducible, lawfully accessible fixture. No TOC or payload offset
/// is inferred from disputed header fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rpf9RegionMap {
    pub file_size: u64,
    pub header: Rpf9Region,
    pub opaque_remainder: Option<Rpf9Region>,
}

impl Rpf9RegionMap {
    pub fn from_file_size(file_size: u64) -> Result<Self, Rpf9RegionMapError> {
        let header_size = RPF9_HEADER_SIZE as u64;
        if file_size < header_size {
            return Err(Rpf9RegionMapError::FileSmallerThanHeader { file_size });
        }

        let remainder_length = file_size - header_size;
        let opaque_remainder = (remainder_length > 0).then_some(Rpf9Region {
            kind: Rpf9RegionKind::OpaqueRemainder,
            offset: header_size,
            length: remainder_length,
        });

        Ok(Self {
            file_size,
            header: Rpf9Region {
                kind: Rpf9RegionKind::FixedHeader,
                offset: 0,
                length: header_size,
            },
            opaque_remainder,
        })
    }
}



/// Errors raised while opening an RPF9 file or reading an explicitly opaque range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rpf9ArchiveError {
    Io { kind: std::io::ErrorKind, message: String },
    Header(Rpf9HeaderError),
    RegionMap(Rpf9RegionMapError),
    RangeOutOfBounds { offset: u64, length: usize, file_size: u64 },
    NotOpaqueRange { offset: u64 },
}

impl fmt::Display for Rpf9ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { kind, message } => write!(f, "RPF9 file I/O failed ({kind:?}): {message}"),
            Self::Header(error) => write!(f, "RPF9 header validation failed: {error}"),
            Self::RegionMap(error) => write!(f, "RPF9 file region validation failed: {error}"),
            Self::RangeOutOfBounds { offset, length, file_size } => write!(
                f,
                "RPF9 range {offset:#x}+{length:#x} exceeds file size {file_size:#x}"
            ),
            Self::NotOpaqueRange { offset } => write!(
                f,
                "RPF9 raw payload reads must start at or after the 64-byte header (got {offset:#x})"
            ),
        }
    }
}

impl std::error::Error for Rpf9ArchiveError {}

fn map_rpf9_io_error(error: std::io::Error) -> Rpf9ArchiveError {
    Rpf9ArchiveError::Io {
        kind: error.kind(),
        message: error.to_string(),
    }
}

/// Read-only, file-backed RPF9 header and opaque-byte reader.
///
/// Opening an archive reads only its fixed 64-byte header. The remaining file
/// stays on disk; callers provide bounded output buffers for raw opaque reads.
/// No TOC fields are interpreted and no archive-sized allocation is performed.
#[derive(Debug)]
pub struct Rpf9ArchiveReader<R> {
    reader: R,
    header: Rpf9Header,
    regions: Rpf9RegionMap,
}

impl<R: std::io::Read + std::io::Seek> Rpf9ArchiveReader<R> {
    pub fn new(mut reader: R) -> Result<Self, Rpf9ArchiveError> {
        use std::io::{Read, Seek, SeekFrom};

        let file_size = reader.seek(SeekFrom::End(0)).map_err(map_rpf9_io_error)?;
        let regions = Rpf9RegionMap::from_file_size(file_size)
            .map_err(Rpf9ArchiveError::RegionMap)?;
        reader.seek(SeekFrom::Start(0)).map_err(map_rpf9_io_error)?;

        let mut raw_header = [0u8; RPF9_HEADER_SIZE];
        reader.read_exact(&mut raw_header).map_err(map_rpf9_io_error)?;
        let header = Rpf9Header::parse(&raw_header).map_err(Rpf9ArchiveError::Header)?;

        Ok(Self { reader, header, regions })
    }

    pub fn header(&self) -> &Rpf9Header { &self.header }

    pub fn regions(&self) -> Rpf9RegionMap { self.regions }

    pub fn file_size(&self) -> u64 { self.regions.file_size }

    /// Reads bytes only from the conservatively classified opaque remainder.
    /// The caller owns the fixed-size output buffer; the file is never loaded
    /// wholesale. The offset is absolute and must be at least 64.
    pub fn read_opaque_range(
        &mut self,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, Rpf9ArchiveError> {
        use std::io::{Read, Seek, SeekFrom};

        if offset < RPF9_HEADER_SIZE as u64 {
            return Err(Rpf9ArchiveError::NotOpaqueRange { offset });
        }
        let length = output.len();
        let length_u64 = u64::try_from(length).map_err(|_| {
            Rpf9ArchiveError::RangeOutOfBounds {
                offset,
                length,
                file_size: self.file_size(),
            }
        })?;
        let end = offset.checked_add(length_u64).ok_or(
            Rpf9ArchiveError::RangeOutOfBounds {
                offset,
                length,
                file_size: self.file_size(),
            },
        )?;
        if end > self.file_size() {
            return Err(Rpf9ArchiveError::RangeOutOfBounds {
                offset,
                length,
                file_size: self.file_size(),
            });
        }

        self.reader.seek(SeekFrom::Start(offset)).map_err(map_rpf9_io_error)?;
        self.reader.read_exact(output).map_err(map_rpf9_io_error)?;
        Ok(length)
    }

    pub fn into_inner(self) -> R { self.reader }
}

impl Rpf9ArchiveReader<std::fs::File> {
    pub fn open(path: impl AsRef<std::path::Path>) -> Result<Self, Rpf9ArchiveError> {
        let file = std::fs::File::open(path).map_err(map_rpf9_io_error)?;
        Self::new(file)
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_backed_reader_reads_only_header_and_bounded_opaque_ranges() {
        use std::io::Cursor;

        let mut bytes = fixture().to_vec();
        bytes.extend_from_slice(b"opaque-fixture-bytes");
        let mut reader = Rpf9ArchiveReader::new(Cursor::new(bytes)).unwrap();

        assert_eq!(reader.file_size(), 64 + b"opaque-fixture-bytes".len() as u64);
        assert_eq!(reader.header().magic(), RPF9_MAGIC);
        assert_eq!(reader.regions().opaque_remainder.unwrap().offset, 64);

        let mut output = [0u8; 6];
        assert_eq!(reader.read_opaque_range(64, &mut output).unwrap(), 6);
        assert_eq!(&output, b"opaque");

        assert!(matches!(
            reader.read_opaque_range(0, &mut [0u8; 4]),
            Err(Rpf9ArchiveError::NotOpaqueRange { offset: 0 })
        ));
        assert!(matches!(
            reader.read_opaque_range(80, &mut [0u8; 8]),
            Err(Rpf9ArchiveError::RangeOutOfBounds { .. })
        ));
    }

    #[test]
    fn file_backed_reader_rejects_truncated_and_invalid_archives() {
        use std::io::Cursor;

        assert!(matches!(
            Rpf9ArchiveReader::new(Cursor::new(vec![0u8; 63])),
            Err(Rpf9ArchiveError::RegionMap(
                Rpf9RegionMapError::FileSmallerThanHeader { file_size: 63 }
            ))
        ));

        let mut invalid = fixture();
        invalid[..4].copy_from_slice(b"RPF7");
        assert!(matches!(
            Rpf9ArchiveReader::new(Cursor::new(invalid.to_vec())),
            Err(Rpf9ArchiveError::Header(Rpf9HeaderError::InvalidMagic { .. }))
        ));
    }

    #[test]
    fn region_map_marks_only_header_and_opaque_remainder() {
        let map = Rpf9RegionMap::from_file_size(4096).unwrap();
        assert_eq!(map.file_size, 4096);
        assert_eq!(map.header.kind, Rpf9RegionKind::FixedHeader);
        assert_eq!(map.header.offset, 0);
        assert_eq!(map.header.length, 64);
        assert_eq!(map.header.end_offset(), Some(64));

        let remainder = map.opaque_remainder.unwrap();
        assert_eq!(remainder.kind, Rpf9RegionKind::OpaqueRemainder);
        assert_eq!(remainder.offset, 64);
        assert_eq!(remainder.length, 4032);
        assert_eq!(remainder.end_offset(), Some(4096));
    }

    #[test]
    fn region_map_has_no_zero_length_remainder_for_header_only_file() {
        let map = Rpf9RegionMap::from_file_size(64).unwrap();
        assert_eq!(map.opaque_remainder, None);
    }

    #[test]
    fn region_map_rejects_files_smaller_than_fixed_header() {
        assert_eq!(
            Rpf9RegionMap::from_file_size(63),
            Err(Rpf9RegionMapError::FileSmallerThanHeader { file_size: 63 })
        );
    }

    #[test]
    fn region_end_offset_is_checked_for_overflow() {
        let region = Rpf9Region {
            kind: Rpf9RegionKind::OpaqueRemainder,
            offset: u64::MAX,
            length: 1,
        };
        assert_eq!(region.end_offset(), None);
    }


    fn fixture() -> [u8; RPF9_HEADER_SIZE] {
        let mut bytes = [0u8; RPF9_HEADER_SIZE];
        bytes[..4].copy_from_slice(&RPF9_MAGIC);
        bytes[4..8].copy_from_slice(&608u32.to_le_bytes());
        bytes[8..12].copy_from_slice(&576u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&144u32.to_le_bytes());
        bytes[0x18..0x1c].copy_from_slice(&0x47A00u32.to_le_bytes());
        bytes
    }

    #[test]
    fn recognizes_rpf9_magic_and_preserves_the_entire_raw_header() {
        let bytes = fixture();
        let header = Rpf9Header::parse(&bytes).unwrap();
        assert_eq!(header.magic(), RPF9_MAGIC);
        assert_eq!(header.as_bytes(), &bytes);
        assert_eq!(header.raw_u32_le(0x04), Some(608));
        assert_eq!(header.raw_u32_le(0x08), Some(576));
        assert_eq!(header.raw_u32_le(0x18), Some(0x47A00));
    }

    #[test]
    fn does_not_read_past_the_fixed_header() {
        let header = Rpf9Header::parse(&fixture()).unwrap();
        assert_eq!(header.raw_u32_le(0x3D), None);
        assert_eq!(header.raw_u64_le(0x39), None);
        assert_eq!(header.raw_u64_le(0x10), Some(0));
    }

    #[test]
    fn rejects_a_truncated_header_before_accessing_fields() {
        assert_eq!(
            Rpf9Header::parse(&[0u8; RPF9_HEADER_SIZE - 1]),
            Err(Rpf9HeaderError::HeaderTooShort {
                actual: RPF9_HEADER_SIZE - 1,
            }),
        );
    }

    #[test]
    fn rejects_non_rpf9_magic() {
        let mut bytes = fixture();
        bytes[..4].copy_from_slice(b"RPF7");
        assert_eq!(
            Rpf9Header::parse(&bytes),
            Err(Rpf9HeaderError::InvalidMagic { actual: *b"RPF7" }),
        );
    }

    #[test]
    fn accepts_larger_file_slices_but_copies_only_the_header() {
        let mut bytes = fixture().to_vec();
        bytes.extend_from_slice(b"payload-not-parsed");
        let header = Rpf9Header::parse(&bytes).unwrap();
        assert_eq!(header.as_bytes().len(), RPF9_HEADER_SIZE);
    }
}
