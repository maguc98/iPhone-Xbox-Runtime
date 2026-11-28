//! Safe, allocation-free PE header inspection.
//!
//! This crate deliberately does not load or execute PE images. It records the
//! guest image's machine type so the runtime can choose a compatible execution
//! backend (or reject an unsupported image before doing any work).
//!
//! The parser is implemented independently from upstream VIctory. It handles
//! the fixed DOS/COFF/PE32+ headers only; it is not a complete PE loader.

#![forbid(unsafe_code)]

use core::fmt;

const DOS_HEADER_MIN_SIZE: usize = 0x40;
const DOS_E_LFANEW_OFFSET: usize = 0x3c;
const COFF_HEADER_SIZE: usize = 20;
const PE_SIGNATURE: &[u8; 4] = b"PE\0\0";
const PE32_PLUS_MAGIC: u16 = 0x020b;

pub const IMAGE_FILE_MACHINE_I386: u16 = 0x014c;
pub const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
pub const IMAGE_FILE_MACHINE_ARM64: u16 = 0xaa64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    X86,
    X86_64,
    Arm64,
    Other(u16),
}

impl Machine {
    fn from_raw(value: u16) -> Self {
        match value {
            IMAGE_FILE_MACHINE_I386 => Self::X86,
            IMAGE_FILE_MACHINE_AMD64 => Self::X86_64,
            IMAGE_FILE_MACHINE_ARM64 => Self::Arm64,
            other => Self::Other(other),
        }
    }

    /// Whether the image machine matches an ARM64 iOS process.
    pub fn matches_ios_arm64(self) -> bool {
        self == Self::Arm64
    }

    /// Whether this image needs an x86-64-to-ARM64 execution strategy.
    pub fn needs_x86_64_translation(self) -> bool {
        self == Self::X86_64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeImageHeader {
    pub machine: Machine,
    pub section_count: u16,
    pub timestamp: u32,
    pub characteristics: u16,
    pub optional_header_size: u16,
    pub entry_point_rva: u32,
    pub image_base: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeHeaderError {
    Truncated(&'static str),
    InvalidDosSignature,
    InvalidPeSignature,
    UnsupportedOptionalHeader(u16),
    OptionalHeaderTooSmall,
    OffsetOverflow,
}

impl fmt::Display for PeHeaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated(part) => write!(f, "truncated PE {part}"),
            Self::InvalidDosSignature => f.write_str("invalid DOS signature"),
            Self::InvalidPeSignature => f.write_str("invalid PE signature"),
            Self::UnsupportedOptionalHeader(magic) => {
                write!(f, "unsupported PE optional-header magic 0x{magic:04x}")
            }
            Self::OptionalHeaderTooSmall => f.write_str("PE32+ optional header is too small"),
            Self::OffsetOverflow => f.write_str("PE header offset overflow"),
        }
    }
}

impl std::error::Error for PeHeaderError {}

/// Parse the DOS, COFF and fixed PE32+ optional-header fields.
///
/// This reads no executable code and accepts no game-specific data. It does
/// not validate sections, imports, relocations, signatures or loadability.
pub fn parse_pe32_plus_header(data: &[u8]) -> Result<PeImageHeader, PeHeaderError> {
    if data.len() < DOS_HEADER_MIN_SIZE {
        return Err(PeHeaderError::Truncated("DOS header"));
    }
    if data.get(0..2) != Some(b"MZ") {
        return Err(PeHeaderError::InvalidDosSignature);
    }

    let pe_offset = read_u32(data, DOS_E_LFANEW_OFFSET)
        .ok_or(PeHeaderError::Truncated("e_lfanew"))? as usize;
    let coff_offset = pe_offset
        .checked_add(PE_SIGNATURE.len())
        .ok_or(PeHeaderError::OffsetOverflow)?;
    let coff_end = coff_offset
        .checked_add(COFF_HEADER_SIZE)
        .ok_or(PeHeaderError::OffsetOverflow)?;
    let signature = data
        .get(pe_offset..coff_offset)
        .ok_or(PeHeaderError::Truncated("signature"))?;
    if signature != PE_SIGNATURE {
        return Err(PeHeaderError::InvalidPeSignature);
    }
    let coff = data
        .get(coff_offset..coff_end)
        .ok_or(PeHeaderError::Truncated("COFF header"))?;

    let machine = u16_at(coff, 0).ok_or(PeHeaderError::Truncated("COFF machine"))?;
    let section_count = u16_at(coff, 2).ok_or(PeHeaderError::Truncated("section count"))?;
    let timestamp = u32_at(coff, 4).ok_or(PeHeaderError::Truncated("timestamp"))?;
    let optional_header_size =
        u16_at(coff, 16).ok_or(PeHeaderError::Truncated("optional-header size"))?;
    let characteristics =
        u16_at(coff, 18).ok_or(PeHeaderError::Truncated("characteristics"))?;

    let optional_offset = coff_end;
    let optional_end = optional_offset
        .checked_add(usize::from(optional_header_size))
        .ok_or(PeHeaderError::OffsetOverflow)?;
    let optional = data
        .get(optional_offset..optional_end)
        .ok_or(PeHeaderError::Truncated("optional header"))?;

    if optional.len() < 32 {
        return Err(PeHeaderError::OptionalHeaderTooSmall);
    }
    let magic = u16_at(optional, 0).ok_or(PeHeaderError::OptionalHeaderTooSmall)?;
    if magic != PE32_PLUS_MAGIC {
        return Err(PeHeaderError::UnsupportedOptionalHeader(magic));
    }

    Ok(PeImageHeader {
        machine: Machine::from_raw(machine),
        section_count,
        timestamp,
        characteristics,
        optional_header_size,
        entry_point_rva: u32_at(optional, 16)
            .ok_or(PeHeaderError::OptionalHeaderTooSmall)?,
        image_base: u64_at(optional, 24)
            .ok_or(PeHeaderError::OptionalHeaderTooSmall)?,
    })
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    Some(u32::from_le_bytes(data.get(offset..end)?.try_into().ok()?))
}

fn u16_at(data: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    Some(u16::from_le_bytes(data.get(offset..end)?.try_into().ok()?))
}

fn u32_at(data: &[u8], offset: usize) -> Option<u32> {
    read_u32(data, offset)
}

fn u64_at(data: &[u8], offset: usize) -> Option<u64> {
    let end = offset.checked_add(8)?;
    Some(u64::from_le_bytes(data.get(offset..end)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PE_OFFSET: usize = 0x80;
    const OPTIONAL_SIZE: u16 = 0xf0;

    fn fixture(machine: u16, magic: u16) -> Vec<u8> {
        let coff = PE_OFFSET + 4;
        let optional = coff + COFF_HEADER_SIZE;
        let mut data = vec![0; optional + usize::from(OPTIONAL_SIZE)];
        data[..2].copy_from_slice(b"MZ");
        data[DOS_E_LFANEW_OFFSET..DOS_E_LFANEW_OFFSET + 4]
            .copy_from_slice(&(PE_OFFSET as u32).to_le_bytes());
        data[PE_OFFSET..PE_OFFSET + 4].copy_from_slice(PE_SIGNATURE);
        data[coff..coff + 2].copy_from_slice(&machine.to_le_bytes());
        data[coff + 2..coff + 4].copy_from_slice(&3u16.to_le_bytes());
        data[coff + 4..coff + 8].copy_from_slice(&1234u32.to_le_bytes());
        data[coff + 16..coff + 18].copy_from_slice(&OPTIONAL_SIZE.to_le_bytes());
        data[coff + 18..coff + 20].copy_from_slice(&0x2022u16.to_le_bytes());
        data[optional..optional + 2].copy_from_slice(&magic.to_le_bytes());
        data[optional + 16..optional + 20].copy_from_slice(&0x1000u32.to_le_bytes());
        data[optional + 24..optional + 32].copy_from_slice(&0x1400_0000_0u64.to_le_bytes());
        data
    }

    #[test]
    fn identifies_xbox_style_amd64_guest_as_translation_required_on_arm64() {
        let header = parse_pe32_plus_header(&fixture(IMAGE_FILE_MACHINE_AMD64, PE32_PLUS_MAGIC))
            .unwrap();
        assert_eq!(header.machine, Machine::X86_64);
        assert!(header.machine.needs_x86_64_translation());
        assert!(!header.machine.matches_ios_arm64());
        assert_eq!(header.entry_point_rva, 0x1000);
        assert_eq!(header.image_base, 0x1_4000_0000);
    }

    #[test]
    fn identifies_arm64_image_without_claiming_it_is_a_supported_runtime() {
        let header = parse_pe32_plus_header(&fixture(IMAGE_FILE_MACHINE_ARM64, PE32_PLUS_MAGIC))
            .unwrap();
        assert!(header.machine.matches_ios_arm64());
        assert!(!header.machine.needs_x86_64_translation());
    }

    #[test]
    fn rejects_bad_signatures_and_non_pe32_plus_headers() {
        let mut bad_dos = fixture(IMAGE_FILE_MACHINE_AMD64, PE32_PLUS_MAGIC);
        bad_dos[0] = b'X';
        assert_eq!(
            parse_pe32_plus_header(&bad_dos),
            Err(PeHeaderError::InvalidDosSignature)
        );

        let mut bad_pe = fixture(IMAGE_FILE_MACHINE_AMD64, PE32_PLUS_MAGIC);
        bad_pe[PE_OFFSET] = b'X';
        assert_eq!(
            parse_pe32_plus_header(&bad_pe),
            Err(PeHeaderError::InvalidPeSignature)
        );

        assert_eq!(
            parse_pe32_plus_header(&fixture(IMAGE_FILE_MACHINE_AMD64, 0x10b)),
            Err(PeHeaderError::UnsupportedOptionalHeader(0x10b))
        );
    }

    #[test]
    fn rejects_truncated_headers_and_overflowing_offsets() {
        assert!(matches!(
            parse_pe32_plus_header(b"MZ"),
            Err(PeHeaderError::Truncated("DOS header"))
        ));

        let mut overflow = vec![0; DOS_HEADER_MIN_SIZE];
        overflow[..2].copy_from_slice(b"MZ");
        overflow[DOS_E_LFANEW_OFFSET..DOS_E_LFANEW_OFFSET + 4]
            .copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            parse_pe32_plus_header(&overflow),
            Err(PeHeaderError::Truncated("signature"))
                | Err(PeHeaderError::OffsetOverflow)
        ));
    }
}
