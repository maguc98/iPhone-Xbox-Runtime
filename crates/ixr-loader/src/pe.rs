//! Defensive parser for AMD64 PE32+ images.
//!
//! Parsing validates offsets and section ranges without allocating guest
//! memory, applying relocations, resolving imports, or executing image code.
//! Mapping is explicit and separate: callers must invoke `map_into` only after
//! validation and after allocating a bounded guest memory region.

use ixr_memory::{GuestMemory, GuestMemoryError};

const DOS_HEADER_MIN_SIZE: usize = 64;
const COFF_HEADER_SIZE: usize = 20;
const SECTION_HEADER_SIZE: usize = 40;
const PE32_PLUS_MAGIC: u16 = 0x020b;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const MAX_SECTIONS: usize = 96;
const OPTIONAL_HEADER_FIXED_SIZE: usize = 112;
const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeError {
    Truncated { offset: usize, required: usize },
    OffsetOverflow,
    InvalidDosSignature,
    InvalidPeOffset,
    InvalidPeSignature,
    UnsupportedMachine { machine: u16 },
    InvalidSectionCount { count: usize },
    OptionalHeaderTooSmall { size: usize },
    UnsupportedOptionalHeader { magic: u16 },
    InvalidFileAlignment { alignment: u32 },
    InvalidSectionAlignment { alignment: u32 },
    InvalidImageBase { image_base: u64 },
    InvalidSizeOfHeaders { size: u32 },
    InvalidSizeOfImage { size: u32 },
    SectionTableOutOfBounds,
    InvalidSectionAlignmentForRva { index: usize, rva: u32 },
    InvalidRawAlignment { index: usize, offset: u32 },
    RawDataBeforeHeaders { index: usize },
    RawDataOutOfBounds { index: usize },
    VirtualRangeOverflow { index: usize },
    SectionOutsideImage { index: usize },
    OverlappingVirtualSections { first: usize, second: usize },
    OverlappingRawSections { first: usize, second: usize },
    InvalidDataDirectoryCount { count: u32, available: usize },
    InvalidEntryPoint { address: u32 },
    InvalidDataDirectoryRange { index: u32 },
    DataDirectoryNotFileBacked { index: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeSection {
    /// The original eight-byte PE section name. It is not assumed to be UTF-8.
    pub raw_name: [u8; 8],
    pub virtual_size: u32,
    pub virtual_address: u32,
    pub raw_size: u32,
    pub raw_offset: u32,
    pub characteristics: u32,
}

impl PeSection {
    pub fn name_bytes(&self) -> &[u8] {
        let end = self.raw_name.iter().position(|byte| *byte == 0).unwrap_or(8);
        &self.raw_name[..end]
    }

    pub fn is_executable(&self) -> bool {
        self.characteristics & IMAGE_SCN_MEM_EXECUTE != 0
    }

    /// The address span reserved by this section in the loaded image.
    pub fn mapped_size(&self) -> u32 {
        self.virtual_size.max(self.raw_size)
    }

    pub fn virtual_end(&self) -> u64 {
        u64::from(self.virtual_address) + u64::from(self.mapped_size())
    }

    pub fn raw_end(&self) -> u64 {
        u64::from(self.raw_offset) + u64::from(self.raw_size)
    }
}

/// RVA and byte length of one PE data directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeDataDirectory {
    pub virtual_address: u32,
    pub size: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RelocationReport {
    pub applied: u32,
    pub skipped_absolute: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pe32PlusImage<'a> {
    file: &'a [u8],
    pub machine: u16,
    pub characteristics: u16,
    pub entry_point_rva: u32,
    pub image_base: u64,
    pub section_alignment: u32,
    pub file_alignment: u32,
    pub size_of_image: u32,
    pub size_of_headers: u32,
    pub sections: Vec<PeSection>,
    pub import_directory: Option<PeDataDirectory>,
    pub base_relocation_directory: Option<PeDataDirectory>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeMapError {
    GuestBaseMismatch { expected: u64, actual: u64 },
    GuestMemoryTooSmall { required: usize, available: usize },
    GuestMemory(GuestMemoryError),
    MissingRelocationDirectory,
    MalformedRelocationBlock { offset: usize },
    UnsupportedRelocationType { kind: u16 },
    RelocationTargetOutOfImage { rva: u32 },
    RelocationAddressOverflow { rva: u32 },
}

impl From<GuestMemoryError> for PeMapError {
    fn from(value: GuestMemoryError) -> Self { Self::GuestMemory(value) }
}

impl<'a> Pe32PlusImage<'a> {
    /// Maps at the preferred ImageBase. No relocation is required.
    pub fn map_into(&self, memory: &mut GuestMemory) -> Result<(), PeMapError> {
        if memory.base_address() != self.image_base {
            return Err(PeMapError::GuestBaseMismatch {
                expected: self.image_base,
                actual: memory.base_address(),
            });
        }
        self.map_into_at(memory).map(|_| ())
    }

    /// Maps the PE image at the base of the supplied GuestMemory.
    ///
    /// If the requested base differs from ImageBase, the relocation directory
    /// must be present and every relocation must be a supported AMD64 DIR64
    /// entry (ABSOLUTE padding entries are ignored). Relocation metadata is
    /// fully validated before guest memory is modified.
    pub fn map_into_at(&self, memory: &mut GuestMemory) -> Result<RelocationReport, PeMapError> {
        let load_base = memory.base_address();
        let required = usize::try_from(self.size_of_image).map_err(|_| {
            PeMapError::GuestMemoryTooSmall { required: usize::MAX, available: memory.size() }
        })?;
        if memory.size() < required {
            return Err(PeMapError::GuestMemoryTooSmall {
                required,
                available: memory.size(),
            });
        }
        load_base.checked_add(u64::from(self.size_of_image))
            .ok_or(PeMapError::GuestMemoryTooSmall { required, available: memory.size() })?;

        let patches = self.build_relocation_patches(load_base)?;
        memory.fill(load_base, required, 0)?;
        let header_len = usize::try_from(self.size_of_headers).map_err(|_| {
            PeMapError::GuestMemoryTooSmall { required: usize::MAX, available: memory.size() }
        })?;
        memory.write(load_base, &self.file[..header_len])?;

        for section in &self.sections {
            if section.raw_size == 0 { continue; }
            let raw_start = usize::try_from(section.raw_offset).map_err(|_| {
                PeMapError::GuestMemoryTooSmall { required: usize::MAX, available: memory.size() }
            })?;
            let raw_len = usize::try_from(section.raw_size).map_err(|_| {
                PeMapError::GuestMemoryTooSmall { required: usize::MAX, available: memory.size() }
            })?;
            let raw_end = raw_start.checked_add(raw_len).ok_or(
                PeMapError::GuestMemoryTooSmall { required, available: memory.size() }
            )?;
            let guest_address = load_base.checked_add(u64::from(section.virtual_address)).ok_or(
                PeMapError::GuestMemoryTooSmall { required, available: memory.size() }
            )?;
            memory.write(guest_address, &self.file[raw_start..raw_end])?;
        }

        for (rva, value) in &patches {
            let address = load_base.checked_add(u64::from(*rva)).ok_or(
                PeMapError::RelocationAddressOverflow { rva: *rva }
            )?;
            memory.write(address, &value.to_le_bytes())?;
        }

        let skipped_absolute = self.relocation_absolute_count(load_base)?;
        Ok(RelocationReport {
            applied: u32::try_from(patches.len()).unwrap_or(u32::MAX),
            skipped_absolute,
        })
    }

    pub fn import_directory(&self) -> Option<PeDataDirectory> {
        self.import_directory
    }

    pub fn base_relocation_directory(&self) -> Option<PeDataDirectory> {
        self.base_relocation_directory
    }

    fn rva_to_file_offset(&self, rva: u32, length: usize) -> Option<usize> {
        let end = u64::from(rva).checked_add(u64::try_from(length).ok()?)?;
        if end <= u64::from(self.size_of_headers) {
            return usize::try_from(rva).ok();
        }
        self.sections.iter().find_map(|section| {
            let start = u64::from(section.virtual_address);
            let raw_end = start.checked_add(u64::from(section.raw_size))?;
            if u64::from(rva) >= start && end <= raw_end {
                let delta = usize::try_from(u64::from(rva) - start).ok()?;
                usize::try_from(section.raw_offset).ok()?.checked_add(delta)
            } else {
                None
            }
        })
    }

    fn build_relocation_patches(&self, load_base: u64) -> Result<Vec<(u32, u64)>, PeMapError> {
        if load_base == self.image_base {
            return Ok(Vec::new());
        }
        let directory = self.base_relocation_directory
            .ok_or(PeMapError::MissingRelocationDirectory)?;
        let offset = self.rva_to_file_offset(
            directory.virtual_address,
            usize::try_from(directory.size).unwrap_or(usize::MAX),
        ).ok_or(PeMapError::MalformedRelocationBlock { offset: 0 })?;
        let end = offset.checked_add(directory.size as usize)
            .ok_or(PeMapError::MalformedRelocationBlock { offset })?;
        let bytes = self.file.get(offset..end)
            .ok_or(PeMapError::MalformedRelocationBlock { offset })?;

        let delta = i128::from(load_base) - i128::from(self.image_base);
        let mut patches = Vec::new();
        let mut cursor = 0usize;
        while cursor < bytes.len() {
            let remaining = bytes.len() - cursor;
            if remaining < 8 {
                return Err(PeMapError::MalformedRelocationBlock { offset: cursor });
            }
            let page_rva = u32_at(bytes, cursor)
                .map_err(|_| PeMapError::MalformedRelocationBlock { offset: cursor })?;
            let block_size = u32_at(bytes, cursor + 4)
                .map_err(|_| PeMapError::MalformedRelocationBlock { offset: cursor + 4 })? as usize;
            if page_rva % 0x1000 != 0 || block_size < 8 || block_size % 2 != 0
                || block_size > remaining
            {
                return Err(PeMapError::MalformedRelocationBlock { offset: cursor });
            }
            let entries = (block_size - 8) / 2;
            for index in 0..entries {
                let entry_offset = cursor + 8 + index * 2;
                let entry = u16_at(bytes, entry_offset)
                    .map_err(|_| PeMapError::MalformedRelocationBlock { offset: entry_offset })?;
                let kind = entry >> 12;
                let within_page = u32::from(entry & 0x0fff);
                match kind {
                    0 => {}
                    10 => {
                        let target_rva = page_rva.checked_add(within_page)
                            .ok_or(PeMapError::RelocationTargetOutOfImage { rva: page_rva })?;
                        if u64::from(target_rva) + 8 > u64::from(self.size_of_image) {
                            return Err(PeMapError::RelocationTargetOutOfImage { rva: target_rva });
                        }
                        let value_offset = self.rva_to_file_offset(target_rva, 8)
                            .ok_or(PeMapError::RelocationTargetOutOfImage { rva: target_rva })?;
                        let original = u64_at(self.file, value_offset)
                            .map_err(|_| PeMapError::RelocationTargetOutOfImage { rva: target_rva })?;
                        let relocated = i128::from(original) + delta;
                        if !(0..=i128::from(u64::MAX)).contains(&relocated) {
                            return Err(PeMapError::RelocationAddressOverflow { rva: target_rva });
                        }
                        patches.push((target_rva, relocated as u64));
                    }
                    other => return Err(PeMapError::UnsupportedRelocationType { kind: other }),
                }
            }
            cursor += block_size;
        }
        Ok(patches)
    }

    fn relocation_absolute_count(&self, load_base: u64) -> Result<u32, PeMapError> {
        if load_base == self.image_base { return Ok(0); }
        let directory = self.base_relocation_directory
            .ok_or(PeMapError::MissingRelocationDirectory)?;
        let offset = self.rva_to_file_offset(directory.virtual_address, directory.size as usize)
            .ok_or(PeMapError::MalformedRelocationBlock { offset: 0 })?;
        let end = offset.checked_add(directory.size as usize)
            .ok_or(PeMapError::MalformedRelocationBlock { offset })?;
        let bytes = self.file.get(offset..end)
            .ok_or(PeMapError::MalformedRelocationBlock { offset })?;
        let mut cursor = 0usize;
        let mut count = 0u32;
        while cursor < bytes.len() {
            if bytes.len() - cursor < 8 {
                return Err(PeMapError::MalformedRelocationBlock { offset: cursor });
            }
            let size = u32_at(bytes, cursor + 4)
                .map_err(|_| PeMapError::MalformedRelocationBlock { offset: cursor + 4 })? as usize;
            if size < 8 || size % 2 != 0 || size > bytes.len() - cursor {
                return Err(PeMapError::MalformedRelocationBlock { offset: cursor });
            }
            for index in 0..((size - 8) / 2) {
                let entry = u16_at(bytes, cursor + 8 + index * 2)
                    .map_err(|_| PeMapError::MalformedRelocationBlock { offset: cursor + 8 + index * 2 })?;
                if entry >> 12 == 0 { count = count.saturating_add(1); }
            }
            cursor += size;
        }
        Ok(count)
    }

    pub fn section_for_rva(&self, rva: u32) -> Option<(usize, &PeSection)> {
        self.sections.iter().enumerate().find(|(_, section)| {
            let start = u64::from(section.virtual_address);
            let end = section.virtual_end();
            u64::from(rva) >= start && u64::from(rva) < end
        })
    }

    pub fn entry_point_section(&self) -> Option<(usize, &PeSection)> {
        if self.entry_point_rva == 0 {
            return None;
        }
        self.section_for_rva(self.entry_point_rva)
    }
}

/// Parses an AMD64 PE32+ image and validates all header/section ranges.
///
/// The parser never trusts a file offset or RVA before checking arithmetic and
/// bounds. It also rejects overlapping section ranges, misaligned mappings,
/// truncated directory metadata, and entry points outside executable sections.
pub fn parse_pe32_plus(bytes: &[u8]) -> Result<Pe32PlusImage<'_>, PeError> {
    if bytes.get(0..2) != Some(b"MZ") {
        return Err(PeError::InvalidDosSignature);
    }
    if bytes.len() < DOS_HEADER_MIN_SIZE {
        return Err(PeError::Truncated {
            offset: 0,
            required: DOS_HEADER_MIN_SIZE,
        });
    }

    let pe_offset = read_u32(bytes, 0x3c)? as usize;
    if pe_offset < DOS_HEADER_MIN_SIZE {
        return Err(PeError::InvalidPeOffset);
    }
    let signature = checked_slice(bytes, pe_offset, 4)?;
    if signature != b"PE\0\0" {
        return Err(PeError::InvalidPeSignature);
    }

    let coff_offset = pe_offset.checked_add(4).ok_or(PeError::OffsetOverflow)?;
    let coff = checked_slice(bytes, coff_offset, COFF_HEADER_SIZE)?;
    let machine = u16_at(coff, 0)?;
    if machine != IMAGE_FILE_MACHINE_AMD64 {
        return Err(PeError::UnsupportedMachine { machine });
    }
    let section_count = usize::from(u16_at(coff, 2)?);
    if section_count == 0 || section_count > MAX_SECTIONS {
        return Err(PeError::InvalidSectionCount { count: section_count });
    }
    let optional_size = usize::from(u16_at(coff, 16)?);
    let optional_offset = coff_offset.checked_add(COFF_HEADER_SIZE)
        .ok_or(PeError::OffsetOverflow)?;
    if optional_size < OPTIONAL_HEADER_FIXED_SIZE {
        return Err(PeError::OptionalHeaderTooSmall { size: optional_size });
    }
    let optional = checked_slice(bytes, optional_offset, optional_size)?;
    let magic = u16_at(optional, 0)?;
    if magic != PE32_PLUS_MAGIC {
        return Err(PeError::UnsupportedOptionalHeader { magic });
    }

    let entry_point_rva = u32_at(optional, 16)?;
    let image_base = u64_at(optional, 24)?;
    let section_alignment = u32_at(optional, 32)?;
    let file_alignment = u32_at(optional, 36)?;
    let size_of_image = u32_at(optional, 56)?;
    let size_of_headers = u32_at(optional, 60)?;
    let directory_count = u32_at(optional, 108)?;

    if !is_power_of_two(section_alignment) || !is_power_of_two(file_alignment)
        || section_alignment < file_alignment
        || (section_alignment < 0x1000 && section_alignment != file_alignment)
        || (section_alignment >= 0x1000 && !(0x200..=0x1_0000).contains(&file_alignment))
    {
        return Err(PeError::InvalidSectionAlignment { alignment: section_alignment });
    }
    if image_base % 65_536 != 0 {
        return Err(PeError::InvalidImageBase { image_base });
    }
    if size_of_headers == 0
        || size_of_headers as usize > bytes.len()
        || size_of_headers % file_alignment != 0
        || size_of_headers > size_of_image
    {
        return Err(PeError::InvalidSizeOfHeaders { size: size_of_headers });
    }
    if size_of_image == 0 || size_of_image % section_alignment != 0 {
        return Err(PeError::InvalidSizeOfImage { size: size_of_image });
    }
    image_base.checked_add(u64::from(size_of_image)).ok_or(PeError::OffsetOverflow)?;

    let available_directories = optional_size
        .checked_sub(OPTIONAL_HEADER_FIXED_SIZE)
        .ok_or(PeError::OptionalHeaderTooSmall { size: optional_size })? / 8;
    if u64::from(directory_count) > available_directories as u64 {
        return Err(PeError::InvalidDataDirectoryCount {
            count: directory_count,
            available: available_directories,
        });
    }

    let section_table_offset = optional_offset.checked_add(optional_size)
        .ok_or(PeError::OffsetOverflow)?;
    let section_table_bytes = section_count.checked_mul(SECTION_HEADER_SIZE)
        .ok_or(PeError::OffsetOverflow)?;
    let section_table_end = section_table_offset.checked_add(section_table_bytes)
        .ok_or(PeError::OffsetOverflow)?;
    if section_table_end > size_of_headers as usize || section_table_end > bytes.len() {
        return Err(PeError::SectionTableOutOfBounds);
    }

    let first_section_rva = align_up(size_of_headers, section_alignment)
        .ok_or(PeError::OffsetOverflow)?;
    let mut sections: Vec<PeSection> = Vec::with_capacity(section_count);
    for index in 0..section_count {
        let offset = section_table_offset
            .checked_add(index.checked_mul(SECTION_HEADER_SIZE).ok_or(PeError::OffsetOverflow)?)
            .ok_or(PeError::OffsetOverflow)?;
        let header = checked_slice(bytes, offset, SECTION_HEADER_SIZE)?;
        let mut raw_name = [0u8; 8];
        raw_name.copy_from_slice(&header[0..8]);
        let section = PeSection {
            raw_name,
            virtual_size: u32_at(header, 8)?,
            virtual_address: u32_at(header, 12)?,
            raw_size: u32_at(header, 16)?,
            raw_offset: u32_at(header, 20)?,
            characteristics: u32_at(header, 36)?,
        };

        if section.mapped_size() != 0 {
            if section.virtual_address % section_alignment != 0 {
                return Err(PeError::InvalidSectionAlignmentForRva {
                    index,
                    rva: section.virtual_address,
                });
            }
            let virtual_end = section.virtual_end();
            if virtual_end > u64::from(u32::MAX) + 1 {
                return Err(PeError::VirtualRangeOverflow { index });
            }
            if virtual_end > u64::from(size_of_image)
                || section.virtual_address < first_section_rva
            {
                return Err(PeError::SectionOutsideImage { index });
            }
        }

        if section.raw_size != 0 {
            if section.raw_offset % file_alignment != 0
                || section.raw_size % file_alignment != 0
            {
                return Err(PeError::InvalidRawAlignment {
                    index,
                    offset: section.raw_offset,
                });
            }
            if section.raw_offset < size_of_headers {
                return Err(PeError::RawDataBeforeHeaders { index });
            }
            let raw_end = section.raw_end();
            if raw_end > bytes.len() as u64 {
                return Err(PeError::RawDataOutOfBounds { index });
            }
        }

        for (previous_index, previous) in sections.iter().enumerate() {
            if ranges_overlap(
                u64::from(section.virtual_address),
                section.virtual_end(),
                u64::from(previous.virtual_address),
                previous.virtual_end(),
            ) {
                return Err(PeError::OverlappingVirtualSections {
                    first: previous_index,
                    second: index,
                });
            }
            if section.raw_size != 0 && previous.raw_size != 0
                && ranges_overlap(
                    u64::from(section.raw_offset),
                    section.raw_end(),
                    u64::from(previous.raw_offset),
                    previous.raw_end(),
                )
            {
                return Err(PeError::OverlappingRawSections {
                    first: previous_index,
                    second: index,
                });
            }
        }
        sections.push(section);
    }

    let read_directory = |index: u32| -> Result<Option<PeDataDirectory>, PeError> {
        if directory_count <= index { return Ok(None); }
        let entry_offset = OPTIONAL_HEADER_FIXED_SIZE
            .checked_add(index as usize * 8).ok_or(PeError::OffsetOverflow)?;
        let virtual_address = u32_at(optional, entry_offset)?;
        let size = u32_at(optional, entry_offset + 4)?;
        if virtual_address == 0 && size == 0 { return Ok(None); }
        let end = u64::from(virtual_address) + u64::from(size);
        if virtual_address == 0 || size == 0 || end > u64::from(size_of_image) {
            return Err(PeError::InvalidDataDirectoryRange { index });
        }
        let header_backed = end <= u64::from(size_of_headers);
        let section_backed = sections.iter().any(|section| {
            let start = u64::from(section.virtual_address);
            let raw_end = start + u64::from(section.raw_size);
            u64::from(virtual_address) >= start && end <= raw_end
        });
        if !header_backed && !section_backed {
            return Err(PeError::DataDirectoryNotFileBacked { index });
        }
        Ok(Some(PeDataDirectory { virtual_address, size }))
    };
    let import_directory = read_directory(1)?;
    let base_relocation_directory = read_directory(5)?;

    if entry_point_rva != 0 {
        let executable_entry = sections.iter().any(|section| {
            section.is_executable()
                && u64::from(entry_point_rva) >= u64::from(section.virtual_address)
                && u64::from(entry_point_rva) < section.virtual_end()
        });
        if !executable_entry {
            return Err(PeError::InvalidEntryPoint { address: entry_point_rva });
        }
    }

    Ok(Pe32PlusImage {
        file: bytes,
        machine,
        characteristics: u16_at(coff, 18)?,
        entry_point_rva,
        image_base,
        section_alignment,
        file_alignment,
        size_of_image,
        size_of_headers,
        sections,
        import_directory,
        base_relocation_directory,
    })
}

fn checked_slice(bytes: &[u8], offset: usize, length: usize) -> Result<&[u8], PeError> {
    let end = offset.checked_add(length).ok_or(PeError::OffsetOverflow)?;
    bytes.get(offset..end).ok_or(PeError::Truncated {
        offset,
        required: length,
    })
}

fn u16_at(bytes: &[u8], offset: usize) -> Result<u16, PeError> {
    let slice = checked_slice(bytes, offset, 2)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, PeError> {
    let slice = checked_slice(bytes, offset, 4)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn u64_at(bytes: &[u8], offset: usize) -> Result<u64, PeError> {
    let slice = checked_slice(bytes, offset, 8)?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3],
        slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, PeError> {
    u32_at(bytes, offset)
}

fn is_power_of_two(value: u32) -> bool {
    value != 0 && value.is_power_of_two()
}

fn align_up(value: u32, alignment: u32) -> Option<u32> {
    value.checked_add(alignment.checked_sub(1)?).map(|sum| sum & !(alignment - 1))
}

fn ranges_overlap(a_start: u64, a_end: u64, b_start: u64, b_end: u64) -> bool {
    a_start < b_end && b_start < a_end
}

#[cfg(test)]
mod tests {
    use super::*;
    use ixr_memory::MemoryBudget;

    const PE_OFFSET: usize = 0x80;
    const OPTIONAL_OFFSET: usize = PE_OFFSET + 4 + COFF_HEADER_SIZE;
    const SECTION_TABLE_OFFSET: usize = OPTIONAL_OFFSET + 0xf0;
    const HEADERS_SIZE: usize = 0x200;
    const RAW_OFFSET: usize = 0x200;
    const RAW_SIZE: usize = 0x200;

    fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }
    fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
        bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn valid_fixture() -> Vec<u8> {
        let mut bytes = vec![0u8; RAW_OFFSET + RAW_SIZE];
        bytes[0..2].copy_from_slice(b"MZ");
        put_u32(&mut bytes, 0x3c, PE_OFFSET as u32);
        bytes[PE_OFFSET..PE_OFFSET + 4].copy_from_slice(b"PE\0\0");

        let coff = PE_OFFSET + 4;
        put_u16(&mut bytes, coff, IMAGE_FILE_MACHINE_AMD64);
        put_u16(&mut bytes, coff + 2, 1);
        put_u16(&mut bytes, coff + 16, 0xf0);
        put_u16(&mut bytes, coff + 18, 0x0022);

        put_u16(&mut bytes, OPTIONAL_OFFSET, PE32_PLUS_MAGIC);
        put_u32(&mut bytes, OPTIONAL_OFFSET + 16, 0x1000);
        put_u64(&mut bytes, OPTIONAL_OFFSET + 24, 0x1_4000_0000);
        put_u32(&mut bytes, OPTIONAL_OFFSET + 32, 0x1000);
        put_u32(&mut bytes, OPTIONAL_OFFSET + 36, 0x200);
        put_u32(&mut bytes, OPTIONAL_OFFSET + 56, 0x2000);
        put_u32(&mut bytes, OPTIONAL_OFFSET + 60, HEADERS_SIZE as u32);
        put_u32(&mut bytes, OPTIONAL_OFFSET + 108, 16);
        put_u32(&mut bytes, OPTIONAL_OFFSET + 112 + 8, 0x1040);
        put_u32(&mut bytes, OPTIONAL_OFFSET + 112 + 12, 0x20);

        let section = SECTION_TABLE_OFFSET;
        bytes[section..section + 8].copy_from_slice(b".text\0\0\0");
        put_u32(&mut bytes, section + 8, 0x300);
        put_u32(&mut bytes, section + 12, 0x1000);
        put_u32(&mut bytes, section + 16, RAW_SIZE as u32);
        put_u32(&mut bytes, section + 20, RAW_OFFSET as u32);
        put_u32(&mut bytes, section + 36, IMAGE_SCN_MEM_EXECUTE | 0x4000_0000);
        bytes[RAW_OFFSET..RAW_OFFSET + RAW_SIZE].fill(0xA5);
        bytes
    }

    #[test]
    fn parses_valid_amd64_pe32_plus_and_section_table() {
        let file = valid_fixture();
        let image = parse_pe32_plus(&file).unwrap();
        assert_eq!(image.machine, IMAGE_FILE_MACHINE_AMD64);
        assert_eq!(image.entry_point_rva, 0x1000);
        assert_eq!(image.image_base, 0x1_4000_0000);
        assert_eq!(image.sections.len(), 1);
        assert_eq!(image.import_directory(), Some(PeDataDirectory {
            virtual_address: 0x1040,
            size: 0x20,
        }));
        assert_eq!(image.base_relocation_directory(), None);
        assert_eq!(image.sections[0].name_bytes(), b".text");
        assert!(image.sections[0].is_executable());
        assert_eq!(image.section_for_rva(0x1100).unwrap().0, 0);
        assert_eq!(image.entry_point_section().unwrap().0, 0);
    }

    #[test]
    fn maps_headers_sections_and_zero_fills_virtual_tail() {
        let file = valid_fixture();
        let image = parse_pe32_plus(&file).unwrap();
        let budget = MemoryBudget::new(0x2000);
        let mut memory = GuestMemory::try_new(&budget, image.image_base, 0x2000).unwrap();
        image.map_into(&mut memory).unwrap();

        assert_eq!(&memory.as_slice()[..HEADERS_SIZE], &file[..HEADERS_SIZE]);
        assert_eq!(&memory.as_slice()[0x1000..0x1200],
            &file[RAW_OFFSET..RAW_OFFSET + RAW_SIZE]);
        assert!(memory.as_slice()[0x1200..0x1300].iter().all(|byte| *byte == 0));
        assert_eq!(budget.used_bytes(), 0x2000);
    }

    #[test]
    fn refuses_mapping_to_wrong_guest_base() {
        let file = valid_fixture();
        let image = parse_pe32_plus(&file).unwrap();
        let budget = MemoryBudget::new(0x2000);
        let mut memory = GuestMemory::try_new(&budget, image.image_base + 0x10000, 0x2000).unwrap();
        assert!(matches!(image.map_into(&mut memory),
            Err(PeMapError::GuestBaseMismatch { .. })));
    }

    #[test]
    fn rejects_bad_dos_and_pe_signatures() {
        let mut bytes = valid_fixture();
        bytes[0] = 0;
        assert_eq!(parse_pe32_plus(&bytes), Err(PeError::InvalidDosSignature));

        let mut bytes = valid_fixture();
        bytes[PE_OFFSET] = 0;
        assert_eq!(parse_pe32_plus(&bytes), Err(PeError::InvalidPeSignature));
    }

    #[test]
    fn rejects_non_amd64_and_non_pe32_plus_images() {
        let mut bytes = valid_fixture();
        put_u16(&mut bytes, PE_OFFSET + 4, 0x014c);
        assert_eq!(
            parse_pe32_plus(&bytes),
            Err(PeError::UnsupportedMachine { machine: 0x014c })
        );

        let mut bytes = valid_fixture();
        put_u16(&mut bytes, OPTIONAL_OFFSET, 0x010b);
        assert_eq!(
            parse_pe32_plus(&bytes),
            Err(PeError::UnsupportedOptionalHeader { magic: 0x010b })
        );
    }

    #[test]
    fn rejects_misaligned_raw_section_size() {
        let mut bytes = valid_fixture();
        put_u32(&mut bytes, SECTION_TABLE_OFFSET + 16, 0x180);
        assert!(matches!(parse_pe32_plus(&bytes),
            Err(PeError::InvalidRawAlignment { index: 0, .. })));
    }

    #[test]
    fn rejects_section_raw_data_outside_file() {
        let mut bytes = valid_fixture();
        put_u32(&mut bytes, SECTION_TABLE_OFFSET + 20, 0x400);
        assert_eq!(
            parse_pe32_plus(&bytes),
            Err(PeError::RawDataOutOfBounds { index: 0 })
        );
    }

    #[test]
    fn rejects_section_virtual_range_outside_image() {
        let mut bytes = valid_fixture();
        put_u32(&mut bytes, OPTIONAL_OFFSET + 56, 0x1000);
        put_u32(&mut bytes, SECTION_TABLE_OFFSET + 8, 0x1800);
        assert_eq!(
            parse_pe32_plus(&bytes),
            Err(PeError::SectionOutsideImage { index: 0 })
        );
    }

    #[test]
    fn rejects_overlapping_virtual_sections() {
        let mut bytes = valid_fixture();
        bytes.resize(RAW_OFFSET + RAW_SIZE * 2, 0);
        put_u16(&mut bytes, PE_OFFSET + 6, 2);
        let second = SECTION_TABLE_OFFSET + SECTION_HEADER_SIZE;
        bytes[second..second + 8].copy_from_slice(b".data\0\0\0");
        put_u32(&mut bytes, second + 8, 0x100);
        put_u32(&mut bytes, second + 12, 0x1000);
        put_u32(&mut bytes, second + 16, RAW_SIZE as u32);
        put_u32(&mut bytes, second + 20, 0x400);
        put_u32(&mut bytes, second + 36, 0x4000_0000);
        put_u32(&mut bytes, OPTIONAL_OFFSET + 56, 0x2000);
        assert_eq!(
            parse_pe32_plus(&bytes),
            Err(PeError::OverlappingVirtualSections { first: 0, second: 1 })
        );
    }

    #[test]
    fn rejects_entry_point_outside_executable_section() {
        let mut bytes = valid_fixture();
        put_u32(&mut bytes, OPTIONAL_OFFSET + 16, 0x3000);
        assert_eq!(
            parse_pe32_plus(&bytes),
            Err(PeError::InvalidEntryPoint { address: 0x3000 })
        );
    }

    #[test]
    fn rejects_optional_header_directory_count_past_header() {
        let mut bytes = valid_fixture();
        put_u32(&mut bytes, OPTIONAL_OFFSET + 108, 17);
        assert_eq!(
            parse_pe32_plus(&bytes),
            Err(PeError::InvalidDataDirectoryCount {
                count: 17,
                available: 16,
            })
        );
    }

    fn relocation_fixture() -> Vec<u8> {
        let mut bytes = valid_fixture();
        bytes.resize(0x600, 0);
        put_u16(&mut bytes, PE_OFFSET + 4 + 2, 2);
        put_u32(&mut bytes, OPTIONAL_OFFSET + 56, 0x3000);
        put_u32(&mut bytes, OPTIONAL_OFFSET + 112 + 5 * 8, 0x2000);
        put_u32(&mut bytes, OPTIONAL_OFFSET + 112 + 5 * 8 + 4, 12);

        let text_pointer = RAW_OFFSET + 0x10;
        put_u64(&mut bytes, text_pointer, 0x1_4000_1234);

        let second = SECTION_TABLE_OFFSET + SECTION_HEADER_SIZE;
        bytes[second..second + 8].copy_from_slice(b".reloc\0\0");
        put_u32(&mut bytes, second + 8, 0x200);
        put_u32(&mut bytes, second + 12, 0x2000);
        put_u32(&mut bytes, second + 16, 0x200);
        put_u32(&mut bytes, second + 20, 0x400);
        put_u32(&mut bytes, second + 36, 0x4200_0040);

        put_u32(&mut bytes, 0x400, 0x1000);
        put_u32(&mut bytes, 0x404, 12);
        put_u16(&mut bytes, 0x408, 0xA010);
        put_u16(&mut bytes, 0x40A, 0x0000);
        bytes
    }

    #[test]
    fn rebases_image_using_dir64_and_skips_absolute_padding() {
        let file = relocation_fixture();
        let image = parse_pe32_plus(&file).unwrap();
        let load_base = image.image_base + 0x10_0000;
        let budget = MemoryBudget::new(0x3000);
        let mut memory = GuestMemory::try_new(&budget, load_base, 0x3000).unwrap();

        let report = image.map_into_at(&mut memory).unwrap();
        let mut relocated = [0u8; 8];
        memory.read(load_base + 0x1010, &mut relocated).unwrap();
        assert_eq!(u64::from_le_bytes(relocated), load_base + 0x1234);
        assert_eq!(report, RelocationReport { applied: 1, skipped_absolute: 1 });
    }

    #[test]
    fn rebasing_without_relocation_directory_is_rejected_before_memory_changes() {
        let file = valid_fixture();
        let image = parse_pe32_plus(&file).unwrap();
        let load_base = image.image_base + 0x10_0000;
        let budget = MemoryBudget::new(0x2000);
        let mut memory = GuestMemory::try_new(&budget, load_base, 0x2000).unwrap();
        memory.fill(load_base, 0x2000, 0xCC).unwrap();

        assert_eq!(image.map_into_at(&mut memory), Err(PeMapError::MissingRelocationDirectory));
        assert!(memory.as_slice().iter().all(|byte| *byte == 0xCC));
    }

    #[test]
    fn unsupported_relocation_type_is_rejected_before_mapping() {
        let mut file = relocation_fixture();
        put_u16(&mut file, 0x408, 0x3010);
        let image = parse_pe32_plus(&file).unwrap();
        let load_base = image.image_base + 0x10_0000;
        let budget = MemoryBudget::new(0x3000);
        let mut memory = GuestMemory::try_new(&budget, load_base, 0x3000).unwrap();
        memory.fill(load_base, 0x3000, 0xCC).unwrap();

        assert_eq!(image.map_into_at(&mut memory),
            Err(PeMapError::UnsupportedRelocationType { kind: 3 }));
        assert!(memory.as_slice().iter().all(|byte| *byte == 0xCC));
    }

    #[test]
    fn rejects_invalid_directory_ranges_and_unbacked_directories() {
        let mut file = valid_fixture();
        put_u32(&mut file, OPTIONAL_OFFSET + 112 + 8, 0x1FF0);
        put_u32(&mut file, OPTIONAL_OFFSET + 112 + 12, 0x40);
        assert_eq!(parse_pe32_plus(&file),
            Err(PeError::InvalidDataDirectoryRange { index: 1 }));

        let mut file = valid_fixture();
        put_u32(&mut file, OPTIONAL_OFFSET + 112 + 8, 0x1800);
        put_u32(&mut file, OPTIONAL_OFFSET + 112 + 12, 0x100);
        assert_eq!(parse_pe32_plus(&file),
            Err(PeError::DataDirectoryNotFileBacked { index: 1 }));
    }

    #[test]
    fn truncated_inputs_fail_without_panicking() {
        for length in 0..valid_fixture().len() {
            let bytes = valid_fixture();
            assert!(parse_pe32_plus(&bytes[..length]).is_err());
        }
    }
}
