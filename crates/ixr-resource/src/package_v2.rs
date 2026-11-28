//! IXRP v2 packages with embedded IXCT chunk tables.
//!
//! The v2 package keeps bulk payloads sequential and file-backed. Each
//! resource stores independently encoded chunks followed by its IXCT table;
//! a compact index at the end points to both. The runtime can then seek to
//! only the chunks needed for a decoded range.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use ixr_memory::{MemoryBudget, MemoryReservation, ReserveError};

use crate::chunks::{
    ChunkTable, ChunkTableFormatError, ResourceCodec, MAX_RESOURCE_CHUNKS,
    SERIALIZED_CHUNK_TABLE_HEADER_SIZE, SERIALIZED_CHUNK_DESCRIPTOR_SIZE,
};
use crate::codec::{decode_zlib, ZlibError};
use crate::decompression::{DecodeError, DecompressionWorkspace};
use crate::packer::{pack_resource, PackError, PackOptions, PackStats};
use crate::{ChunkCache, ResourceId};

pub const PACKAGE_V2_VERSION: u16 = 2;
pub const PACKAGE_V2_HEADER_SIZE: usize = 24;
pub const PACKAGE_V2_INDEX_ENTRY_SIZE: usize = 40;
pub const PACKAGE_V2_MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;
pub const PACKAGE_V2_MAX_TABLE_BYTES: usize =
    SERIALIZED_CHUNK_TABLE_HEADER_SIZE + MAX_RESOURCE_CHUNKS * SERIALIZED_CHUNK_DESCRIPTOR_SIZE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackageEntryV2 {
    pub id: ResourceId,
    pub payload_offset: u64,
    pub payload_size: u64,
    pub table_offset: u64,
    pub table_size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageV2Error {
    Io(io::ErrorKind),
    InvalidHeader,
    UnsupportedVersion(u16),
    UnsupportedIndexEntrySize(u32),
    IndexTooLarge { bytes: usize, maximum: usize },
    IndexOutOfBounds,
    InvalidDataLayout,
    ArithmeticOverflow,
    TooManyResources { count: usize, maximum: usize },
    DuplicateId(ResourceId),
    ResourceNotFound(ResourceId),
    InvalidTableSize { bytes: u64, maximum: usize },
    TableIdMismatch { expected: ResourceId, actual: ResourceId },
    TablePayloadSizeMismatch { expected: u64, actual: u64 },
    MemoryBudget(ReserveError),
    AllocationFailed { bytes: usize },
    ChunkTableFormat(ChunkTableFormatError),
    Pack(PackError),
    Decode(DecodeError<PackageDecodeError>),
    WorkspaceTooSmall {
        required_input: usize,
        available_input: usize,
        required_output: usize,
        available_output: usize,
    },
    DecodedSizeMismatch { expected: usize, actual: usize },
    RangeOutOfBounds,
    BuilderFailed,
}

impl std::fmt::Display for PackageV2Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for PackageV2Error {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageDecodeError {
    Zlib(ZlibError),
    StoredSizeMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedRangeStats {
    pub bytes_written: usize,
    /// Chunks read from the package and decoded during this request.
    pub chunks_decoded: usize,
    /// Chunks copied from the shared decoded LRU cache.
    pub cache_hits: usize,
    /// Newly decoded chunks retained in the shared LRU cache.
    pub cache_insertions: usize,
}

/// Sequential package writer. Call add_resource repeatedly, then finish.
#[derive(Debug)]
pub struct PackageWriterV2<W> {
    writer: W,
    entries: Vec<PackageEntryV2>,
    ids: HashSet<ResourceId>,
    failed: bool,
}

impl<W: Write + Seek> PackageWriterV2<W> {
    pub fn new(mut writer: W) -> Result<Self, PackageV2Error> {
        writer
            .write_all(&[0u8; PACKAGE_V2_HEADER_SIZE])
            .map_err(|error| PackageV2Error::Io(error.kind()))?;
        Ok(Self {
            writer,
            entries: Vec::new(),
            ids: HashSet::new(),
            failed: false,
        })
    }

    /// Adds one resource. Payload is streamed chunk-by-chunk; only its compact
    /// IXCT table is retained briefly in memory before it is appended.
    pub fn add_resource<R: Read>(
        &mut self,
        id: ResourceId,
        input: &mut R,
        decoded_size: u64,
        options: PackOptions,
        budget: &MemoryBudget,
    ) -> Result<PackStats, PackageV2Error> {
        if self.failed {
            return Err(PackageV2Error::BuilderFailed);
        }
        if self.ids.contains(&id) {
            return Err(PackageV2Error::DuplicateId(id));
        }
        if self.entries.len() >= PACKAGE_V2_MAX_INDEX_BYTES / PACKAGE_V2_INDEX_ENTRY_SIZE {
            return Err(PackageV2Error::TooManyResources {
                count: self.entries.len() + 1,
                maximum: PACKAGE_V2_MAX_INDEX_BYTES / PACKAGE_V2_INDEX_ENTRY_SIZE,
            });
        }

        self.entries
            .try_reserve(1)
            .map_err(|_| PackageV2Error::AllocationFailed {
                bytes: std::mem::size_of::<PackageEntryV2>(),
            })?;
        self.ids
            .try_reserve(1)
            .map_err(|_| PackageV2Error::AllocationFailed {
                bytes: std::mem::size_of::<ResourceId>(),
            })?;

        let result = self.add_resource_inner(id, input, decoded_size, options, budget);
        if result.is_err() {
            // A streaming write can fail after a partial payload has reached
            // the destination. Do not allow finish() to emit a corrupt file.
            self.failed = true;
        }
        result
    }

    fn add_resource_inner<R: Read>(
        &mut self,
        id: ResourceId,
        input: &mut R,
        decoded_size: u64,
        options: PackOptions,
        budget: &MemoryBudget,
    ) -> Result<PackStats, PackageV2Error> {
        let payload_offset = self.writer
            .seek(SeekFrom::Current(0))
            .map_err(|error| PackageV2Error::Io(error.kind()))?;

        let packed = pack_resource(
            id,
            input,
            &mut self.writer,
            decoded_size,
            options,
            budget,
        ).map_err(PackageV2Error::Pack)?;

        let table_offset = self.writer
            .seek(SeekFrom::Current(0))
            .map_err(|error| PackageV2Error::Io(error.kind()))?;
        let table_len = packed.table.serialized_len()
            .map_err(PackageV2Error::ChunkTableFormat)?;
        let mut table_bytes = Vec::new();
        table_bytes
            .try_reserve_exact(table_len)
            .map_err(|_| PackageV2Error::AllocationFailed { bytes: table_len })?;
        table_bytes.resize(table_len, 0);
        packed.table.write_serialized(&mut table_bytes)
            .map_err(PackageV2Error::ChunkTableFormat)?;
        self.writer.write_all(&table_bytes)
            .map_err(|error| PackageV2Error::Io(error.kind()))?;

        let entry = PackageEntryV2 {
            id,
            payload_offset,
            payload_size: packed.stats.encoded_bytes,
            table_offset,
            table_size: table_len as u64,
        };
        self.entries.push(entry);
        self.ids.insert(id);
        Ok(packed.stats)
    }

    /// Finalizes the package index and returns the underlying writer.
    pub fn finish(mut self) -> Result<W, PackageV2Error> {
        if self.failed {
            return Err(PackageV2Error::BuilderFailed);
        }
        let index_offset = self.writer
            .seek(SeekFrom::Current(0))
            .map_err(|error| PackageV2Error::Io(error.kind()))?;
        let index_bytes = self.entries.len()
            .checked_mul(PACKAGE_V2_INDEX_ENTRY_SIZE)
            .ok_or(PackageV2Error::ArithmeticOverflow)?;
        if index_bytes > PACKAGE_V2_MAX_INDEX_BYTES {
            return Err(PackageV2Error::IndexTooLarge {
                bytes: index_bytes,
                maximum: PACKAGE_V2_MAX_INDEX_BYTES,
            });
        }

        for entry in &self.entries {
            let mut raw = [0u8; PACKAGE_V2_INDEX_ENTRY_SIZE];
            raw[0..8].copy_from_slice(&entry.id.0.to_le_bytes());
            raw[8..16].copy_from_slice(&entry.payload_offset.to_le_bytes());
            raw[16..24].copy_from_slice(&entry.payload_size.to_le_bytes());
            raw[24..32].copy_from_slice(&entry.table_offset.to_le_bytes());
            raw[32..40].copy_from_slice(&entry.table_size.to_le_bytes());
            self.writer.write_all(&raw)
                .map_err(|error| PackageV2Error::Io(error.kind()))?;
        }

        let count = u32::try_from(self.entries.len())
            .map_err(|_| PackageV2Error::ArithmeticOverflow)?;
        let entry_size = u32::try_from(PACKAGE_V2_INDEX_ENTRY_SIZE)
            .map_err(|_| PackageV2Error::ArithmeticOverflow)?;
        let mut header = [0u8; PACKAGE_V2_HEADER_SIZE];
        header[0..4].copy_from_slice(b"IXRP");
        header[4..6].copy_from_slice(&PACKAGE_V2_VERSION.to_le_bytes());
        header[8..12].copy_from_slice(&count.to_le_bytes());
        header[12..16].copy_from_slice(&entry_size.to_le_bytes());
        header[16..24].copy_from_slice(&index_offset.to_le_bytes());

        self.writer.seek(SeekFrom::Start(0))
            .map_err(|error| PackageV2Error::Io(error.kind()))?;
        self.writer.write_all(&header)
            .map_err(|error| PackageV2Error::Io(error.kind()))?;
        self.writer.flush()
            .map_err(|error| PackageV2Error::Io(error.kind()))?;
        Ok(self.writer)
    }
}

#[derive(Debug)]
pub struct PackageReaderV2<R> {
    reader: R,
    entries: HashMap<ResourceId, PackageEntryV2>,
    file_len: u64,
    index_reservation: Option<MemoryReservation>,
}

impl<R: Read + Seek> PackageReaderV2<R> {
    pub fn from_reader(reader: R) -> Result<Self, PackageV2Error> {
        Self::from_reader_inner(reader, None)
    }

    pub fn from_reader_with_budget(
        reader: R,
        budget: &MemoryBudget,
    ) -> Result<Self, PackageV2Error> {
        Self::from_reader_inner(reader, Some(budget))
    }

    fn from_reader_inner(
        mut reader: R,
        budget: Option<&MemoryBudget>,
    ) -> Result<Self, PackageV2Error> {
        let file_len = reader.seek(SeekFrom::End(0))
            .map_err(|error| PackageV2Error::Io(error.kind()))?;
        if file_len < PACKAGE_V2_HEADER_SIZE as u64 {
            return Err(PackageV2Error::InvalidHeader);
        }

        reader.seek(SeekFrom::Start(0))
            .map_err(|error| PackageV2Error::Io(error.kind()))?;
        let mut header = [0u8; PACKAGE_V2_HEADER_SIZE];
        reader.read_exact(&mut header)
            .map_err(|error| PackageV2Error::Io(error.kind()))?;
        if &header[0..4] != b"IXRP" {
            return Err(PackageV2Error::InvalidHeader);
        }

        let version = u16::from_le_bytes([header[4], header[5]]);
        if version != PACKAGE_V2_VERSION {
            return Err(PackageV2Error::UnsupportedVersion(version));
        }
        if header[6..8].iter().any(|byte| *byte != 0) {
            return Err(PackageV2Error::InvalidHeader);
        }
        let count = u32::from_le_bytes(header[8..12].try_into()
            .map_err(|_| PackageV2Error::InvalidHeader)?) as usize;
        let entry_size = u32::from_le_bytes(header[12..16].try_into()
            .map_err(|_| PackageV2Error::InvalidHeader)?);
        if entry_size as usize != PACKAGE_V2_INDEX_ENTRY_SIZE {
            return Err(PackageV2Error::UnsupportedIndexEntrySize(entry_size));
        }
        let index_offset = u64::from_le_bytes(header[16..24].try_into()
            .map_err(|_| PackageV2Error::InvalidHeader)?);

        let index_bytes = count.checked_mul(PACKAGE_V2_INDEX_ENTRY_SIZE)
            .ok_or(PackageV2Error::ArithmeticOverflow)?;
        if index_bytes > PACKAGE_V2_MAX_INDEX_BYTES {
            return Err(PackageV2Error::IndexTooLarge {
                bytes: index_bytes,
                maximum: PACKAGE_V2_MAX_INDEX_BYTES,
            });
        }
        let index_end = index_offset.checked_add(index_bytes as u64)
            .ok_or(PackageV2Error::ArithmeticOverflow)?;
        if index_offset < PACKAGE_V2_HEADER_SIZE as u64 || index_end != file_len {
            return Err(PackageV2Error::IndexOutOfBounds);
        }

        let bucket_count = if count == 0 {
            0
        } else {
            count.checked_add(1)
                .ok_or(PackageV2Error::ArithmeticOverflow)?
                .max(4)
                .checked_next_power_of_two()
                .ok_or(PackageV2Error::ArithmeticOverflow)?
        };
        let bucket_bytes = std::mem::size_of::<(ResourceId, PackageEntryV2)>()
            .checked_add(1)
            .ok_or(PackageV2Error::ArithmeticOverflow)?;
        let map_estimate = bucket_count
            .checked_mul(bucket_bytes)
            .and_then(|bytes| bytes.checked_add(std::mem::size_of::<[usize; 2]>())) 
            .ok_or(PackageV2Error::ArithmeticOverflow)?;
        let reservation_bytes = index_bytes.checked_add(map_estimate)
            .ok_or(PackageV2Error::ArithmeticOverflow)?;
        let mut index_reservation = budget
            .map(|budget| budget.try_reserve(reservation_bytes)
                .map_err(PackageV2Error::MemoryBudget))
            .transpose()?;

        let mut raw_index = Vec::new();
        raw_index.try_reserve_exact(index_bytes)
            .map_err(|_| PackageV2Error::AllocationFailed { bytes: index_bytes })?;
        raw_index.resize(index_bytes, 0);
        reader.seek(SeekFrom::Start(index_offset))
            .map_err(|error| PackageV2Error::Io(error.kind()))?;
        reader.read_exact(&mut raw_index)
            .map_err(|error| PackageV2Error::Io(error.kind()))?;

        let mut entries = HashMap::new();
        entries.try_reserve(count)
            .map_err(|_| PackageV2Error::AllocationFailed { bytes: map_estimate })?;
        let mut expected_data_offset = PACKAGE_V2_HEADER_SIZE as u64;
        for raw in raw_index.chunks_exact(PACKAGE_V2_INDEX_ENTRY_SIZE) {
            let id = ResourceId(u64::from_le_bytes(raw[0..8].try_into()
                .map_err(|_| PackageV2Error::InvalidHeader)?));
            let payload_offset = u64::from_le_bytes(raw[8..16].try_into()
                .map_err(|_| PackageV2Error::InvalidHeader)?);
            let payload_size = u64::from_le_bytes(raw[16..24].try_into()
                .map_err(|_| PackageV2Error::InvalidHeader)?);
            let table_offset = u64::from_le_bytes(raw[24..32].try_into()
                .map_err(|_| PackageV2Error::InvalidHeader)?);
            let table_size = u64::from_le_bytes(raw[32..40].try_into()
                .map_err(|_| PackageV2Error::InvalidHeader)?);

            if payload_offset != expected_data_offset || table_offset != payload_offset
                .checked_add(payload_size).ok_or(PackageV2Error::ArithmeticOverflow)?
            {
                return Err(PackageV2Error::InvalidDataLayout);
            }
            if table_size < SERIALIZED_CHUNK_TABLE_HEADER_SIZE as u64
                || table_size > PACKAGE_V2_MAX_TABLE_BYTES as u64
            {
                return Err(PackageV2Error::InvalidTableSize {
                    bytes: table_size,
                    maximum: PACKAGE_V2_MAX_TABLE_BYTES,
                });
            }
            expected_data_offset = table_offset.checked_add(table_size)
                .ok_or(PackageV2Error::ArithmeticOverflow)?;
            if expected_data_offset > index_offset {
                return Err(PackageV2Error::IndexOutOfBounds);
            }

            let entry = PackageEntryV2 {
                id, payload_offset, payload_size, table_offset, table_size,
            };
            if entries.insert(id, entry).is_some() {
                return Err(PackageV2Error::DuplicateId(id));
            }
        }
        if expected_data_offset != index_offset {
            return Err(PackageV2Error::InvalidDataLayout);
        }

        drop(raw_index);
        if let Some(reservation) = index_reservation.as_mut() {
            reservation.resize(map_estimate).map_err(PackageV2Error::MemoryBudget)?;
        }

        Ok(Self { reader, entries, file_len, index_reservation })
    }

    pub fn file_len(&self) -> u64 { self.file_len }
    pub fn resource_count(&self) -> usize { self.entries.len() }

    pub fn index_reserved_bytes(&self) -> usize {
        self.index_reservation.as_ref().map_or(0, MemoryReservation::bytes)
    }

    pub fn entry(&self, id: ResourceId) -> Result<PackageEntryV2, PackageV2Error> {
        self.entries.get(&id).copied().ok_or(PackageV2Error::ResourceNotFound(id))
    }

    /// Loads one IXCT table. The serialized table bytes and retained descriptor
    /// array both count against the supplied shared memory budget while parsing.
    pub fn load_chunk_table(
        &mut self,
        id: ResourceId,
        budget: &MemoryBudget,
    ) -> Result<ChunkTable, PackageV2Error> {
        let entry = self.entry(id)?;
        let table_size = usize::try_from(entry.table_size)
            .map_err(|_| PackageV2Error::ArithmeticOverflow)?;
        let raw_reservation = budget.try_reserve(table_size)
            .map_err(PackageV2Error::MemoryBudget)?;
        let mut raw_table = Vec::new();
        raw_table.try_reserve_exact(table_size)
            .map_err(|_| PackageV2Error::AllocationFailed { bytes: table_size })?;
        raw_table.resize(table_size, 0);
        self.reader.seek(SeekFrom::Start(entry.table_offset))
            .map_err(|error| PackageV2Error::Io(error.kind()))?;
        self.reader.read_exact(&mut raw_table)
            .map_err(|error| PackageV2Error::Io(error.kind()))?;

        let table = ChunkTable::parse_serialized(budget, &raw_table)
            .map_err(PackageV2Error::ChunkTableFormat)?;
        drop(raw_table);
        drop(raw_reservation);

        if table.resource_id() != id {
            return Err(PackageV2Error::TableIdMismatch {
                expected: id,
                actual: table.resource_id(),
            });
        }
        if table.compressed_size() != entry.payload_size {
            return Err(PackageV2Error::TablePayloadSizeMismatch {
                expected: entry.payload_size,
                actual: table.compressed_size(),
            });
        }
        Ok(table)
    }

    /// Reads an arbitrary decoded resource range by seeking only the chunks
    /// that overlap it. The caller supplies reusable, budgeted decode buffers.
    pub fn read_decoded_range(
        &mut self,
        table: &ChunkTable,
        relative_offset: u64,
        output: &mut [u8],
        workspace: &mut DecompressionWorkspace,
    ) -> Result<DecodedRangeStats, PackageV2Error> {
        self.read_decoded_range_inner(table, relative_offset, output, workspace, None)
    }

    /// Reads a decoded range with the shared decoded-chunk LRU cache.
    ///
    /// Cache insertion is opportunistic: a cache-capacity or shared-budget
    /// failure never fails the requested read. The package index supplies a
    /// stable namespace so equal resource IDs in different packages cannot
    /// alias one another's decoded chunks.
    pub fn read_decoded_range_cached(
        &mut self,
        table: &ChunkTable,
        relative_offset: u64,
        output: &mut [u8],
        workspace: &mut DecompressionWorkspace,
        cache: &mut ChunkCache,
        namespace: u64,
    ) -> Result<DecodedRangeStats, PackageV2Error> {
        self.read_decoded_range_inner(
            table,
            relative_offset,
            output,
            workspace,
            Some((cache, namespace)),
        )
    }

    fn read_decoded_range_inner(
        &mut self,
        table: &ChunkTable,
        relative_offset: u64,
        output: &mut [u8],
        workspace: &mut DecompressionWorkspace,
        mut cache: Option<(&mut ChunkCache, u64)>,
    ) -> Result<DecodedRangeStats, PackageV2Error> {
        let entry = self.entry(table.resource_id())?;
        if table.compressed_size() != entry.payload_size {
            return Err(PackageV2Error::TablePayloadSizeMismatch {
                expected: entry.payload_size,
                actual: table.compressed_size(),
            });
        }

        let output_len = u64::try_from(output.len())
            .map_err(|_| PackageV2Error::ArithmeticOverflow)?;
        let requested_end = relative_offset.checked_add(output_len)
            .ok_or(PackageV2Error::ArithmeticOverflow)?;
        if requested_end > table.decoded_size() {
            return Err(PackageV2Error::RangeOutOfBounds);
        }
        if output.is_empty() {
            return Ok(DecodedRangeStats {
                bytes_written: 0,
                chunks_decoded: 0,
                cache_hits: 0,
                cache_insertions: 0,
            });
        }

        let mut current_offset = relative_offset;
        let mut output_cursor = 0usize;
        let mut chunks_decoded = 0usize;
        let mut cache_hits = 0usize;
        let mut cache_insertions = 0usize;

        while output_cursor < output.len() {
            let (_, chunk) = table.chunk_for_decoded_offset(current_offset)
                .ok_or(PackageV2Error::RangeOutOfBounds)?;
            let compressed_len = chunk.compressed_size as usize;
            let decoded_len = chunk.decoded_size as usize;
            let input_capacity = workspace.input_capacity();
            let output_capacity = workspace.output_capacity();
            if compressed_len > input_capacity || decoded_len > output_capacity {
                return Err(PackageV2Error::WorkspaceTooSmall {
                    required_input: compressed_len,
                    available_input: input_capacity,
                    required_output: decoded_len,
                    available_output: output_capacity,
                });
            }

            let within_chunk = usize::try_from(current_offset - chunk.decoded_offset)
                .map_err(|_| PackageV2Error::ArithmeticOverflow)?;
            let segment_len = (decoded_len - within_chunk)
                .min(output.len() - output_cursor);
            let segment_end = within_chunk.checked_add(segment_len)
                .ok_or(PackageV2Error::ArithmeticOverflow)?;
            let cache_key = chunk.compressed_offset;

            let mut cache_hit = false;
            if let Some((cache_ref, namespace)) = cache.as_mut() {
                if let Some(cached) = cache_ref.get_scoped(
                    *namespace,
                    table.resource_id(),
                    cache_key,
                ) {
                    if cached.len() == decoded_len {
                        output[output_cursor..output_cursor + segment_len]
                            .copy_from_slice(&cached[within_chunk..segment_end]);
                        cache_hit = true;
                    }
                }
            }

            if cache_hit {
                cache_hits += 1;
            } else {
                let absolute_offset = entry.payload_offset.checked_add(chunk.compressed_offset)
                    .ok_or(PackageV2Error::ArithmeticOverflow)?;
                let absolute_end = absolute_offset.checked_add(u64::from(chunk.compressed_size))
                    .ok_or(PackageV2Error::ArithmeticOverflow)?;
                let payload_end = entry.payload_offset.checked_add(entry.payload_size)
                    .ok_or(PackageV2Error::ArithmeticOverflow)?;
                if absolute_end > payload_end {
                    return Err(PackageV2Error::InvalidDataLayout);
                }

                self.reader.seek(SeekFrom::Start(absolute_offset))
                    .map_err(|error| PackageV2Error::Io(error.kind()))?;
                self.reader.read_exact(&mut workspace.input_buffer_mut()[..compressed_len])
                    .map_err(|error| PackageV2Error::Io(error.kind()))?;

                let decoded = workspace.decode(compressed_len, |encoded, target| {
                    let target = target.get_mut(..decoded_len)
                        .ok_or(PackageDecodeError::StoredSizeMismatch)?;
                    match chunk.codec {
                        ResourceCodec::Stored => {
                            if encoded.len() != decoded_len {
                                return Err(PackageDecodeError::StoredSizeMismatch);
                            }
                            target.copy_from_slice(encoded);
                            Ok(decoded_len)
                        }
                        ResourceCodec::Zlib => decode_zlib(encoded, target)
                            .map_err(PackageDecodeError::Zlib),
                    }
                }).map_err(PackageV2Error::Decode)?;

                if decoded.len() != decoded_len {
                    return Err(PackageV2Error::DecodedSizeMismatch {
                        expected: decoded_len,
                        actual: decoded.len(),
                    });
                }

                output[output_cursor..output_cursor + segment_len]
                    .copy_from_slice(&decoded[within_chunk..segment_end]);

                if let Some((cache_ref, namespace)) = cache.as_mut() {
                    if cache_ref.insert_copy_scoped(
                        *namespace,
                        table.resource_id(),
                        cache_key,
                        decoded,
                    ) {
                        cache_insertions += 1;
                    }
                }
                chunks_decoded += 1;
            }

            output_cursor += segment_len;
            current_offset = current_offset.checked_add(segment_len as u64)
                .ok_or(PackageV2Error::ArithmeticOverflow)?;
        }

        Ok(DecodedRangeStats {
            bytes_written: output_cursor,
            chunks_decoded,
            cache_hits,
            cache_insertions,
        })
    }
}

impl PackageReaderV2<File> {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, PackageV2Error> {
        let file = File::open(path).map_err(|error| PackageV2Error::Io(error.kind()))?;
        Self::from_reader(file)
    }

    pub fn open_with_budget(
        path: impl AsRef<Path>,
        budget: &MemoryBudget,
    ) -> Result<Self, PackageV2Error> {
        let file = File::open(path).map_err(|error| PackageV2Error::Io(error.kind()))?;
        Self::from_reader_with_budget(file, budget)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn multi_resource_package_round_trips_and_reads_only_requested_chunks() {
        let repeated = vec![b'R'; 40 * 1024];
        let random: Vec<u8> = (0..16_384usize)
            .scan(0x9876_5432u32, |state, _| {
                *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                Some((*state >> 24) as u8)
            })
            .collect();

        let build_budget = MemoryBudget::new(8 * 1024 * 1024);
        let mut writer = PackageWriterV2::new(Cursor::new(Vec::new())).unwrap();
        let repeated_stats = writer.add_resource(
            ResourceId(10),
            &mut Cursor::new(repeated.clone()),
            repeated.len() as u64,
            PackOptions { chunk_size: 4096, ..PackOptions::default() },
            &build_budget,
        ).unwrap();
        let random_stats = writer.add_resource(
            ResourceId(20),
            &mut Cursor::new(random.clone()),
            random.len() as u64,
            PackOptions { chunk_size: 4096, ..PackOptions::default() },
            &build_budget,
        ).unwrap();
        assert!(repeated_stats.encoded_bytes < repeated_stats.decoded_bytes);
        assert_eq!(random_stats.encoded_bytes, random_stats.decoded_bytes);
        assert_eq!(build_budget.used_bytes(), 0);

        let cursor = writer.finish().unwrap();
        let package_bytes = cursor.into_inner();
        assert!(package_bytes.len() < repeated.len() + random.len() + 2048);

        let runtime_budget = MemoryBudget::new(8 * 1024 * 1024);
        let mut reader = PackageReaderV2::from_reader_with_budget(
            Cursor::new(package_bytes),
            &runtime_budget,
        ).unwrap();
        assert_eq!(reader.resource_count(), 2);

        let repeated_table = reader.load_chunk_table(ResourceId(10), &runtime_budget).unwrap();
        let random_table = reader.load_chunk_table(ResourceId(20), &runtime_budget).unwrap();
        let max_input = repeated_table.max_compressed_chunk_size()
            .max(random_table.max_compressed_chunk_size());
        let max_output = repeated_table.max_decoded_chunk_size()
            .max(random_table.max_decoded_chunk_size());
        let mut workspace = DecompressionWorkspace::try_new(
            &runtime_budget, max_input, max_output,
        ).unwrap();

        let mut partial = vec![0u8; 7000];
        let stats = reader.read_decoded_range(
            &repeated_table, 3500, &mut partial, &mut workspace,
        ).unwrap();
        assert_eq!(stats.bytes_written, partial.len());
        assert_eq!(stats.chunks_decoded, 3);
        assert_eq!(partial, repeated[3500..10_500]);

        let mut random_output = vec![0u8; random.len()];
        let stats = reader.read_decoded_range(
            &random_table, 0, &mut random_output, &mut workspace,
        ).unwrap();
        assert_eq!(stats.chunks_decoded, 4);
        assert_eq!(random_output, random);
    }

    #[test]
    fn reader_rejects_a_corrupted_chunk_table_header() {
        let budget = MemoryBudget::new(1024 * 1024);
        let mut writer = PackageWriterV2::new(Cursor::new(Vec::new())).unwrap();
        writer.add_resource(
            ResourceId(77),
            &mut Cursor::new(b"small asset".to_vec()),
            11,
            PackOptions { chunk_size: 1024, ..PackOptions::default() },
            &budget,
        ).unwrap();
        let mut bytes = writer.finish().unwrap().into_inner();

        let index_offset = u64::from_le_bytes(bytes[16..24].try_into().unwrap()) as usize;
        let table_offset = u64::from_le_bytes(
            bytes[index_offset + 24..index_offset + 32].try_into().unwrap(),
        ) as usize;
        bytes[table_offset] = b'X';

        let mut reader = PackageReaderV2::from_reader(Cursor::new(bytes)).unwrap();
        assert_eq!(
            reader.load_chunk_table(ResourceId(77), &MemoryBudget::new(1024 * 1024))
                .unwrap_err(),
            PackageV2Error::ChunkTableFormat(ChunkTableFormatError::InvalidMagic),
        );
    }

    #[test]
    fn reader_rejects_a_package_with_a_broken_contiguous_data_layout() {
        let budget = MemoryBudget::new(1024 * 1024);
        let mut writer = PackageWriterV2::new(Cursor::new(Vec::new())).unwrap();
        writer.add_resource(
            ResourceId(1),
            &mut Cursor::new(vec![7u8; 100]),
            100,
            PackOptions { chunk_size: 50, ..PackOptions::default() },
            &budget,
        ).unwrap();
        let mut bytes = writer.finish().unwrap().into_inner();

        let index_offset = u64::from_le_bytes(bytes[16..24].try_into().unwrap()) as usize;
        bytes[index_offset + 8..index_offset + 16].copy_from_slice(&999u64.to_le_bytes());
        assert!(matches!(
            PackageReaderV2::from_reader(Cursor::new(bytes)),
            Err(PackageV2Error::InvalidDataLayout),
        ));
    }

    #[test]
    fn empty_resources_are_supported_in_v2_packages() {
        let budget = MemoryBudget::new(1024 * 1024);
        let mut writer = PackageWriterV2::new(Cursor::new(Vec::new())).unwrap();
        writer.add_resource(
            ResourceId(9),
            &mut Cursor::new(Vec::<u8>::new()),
            0,
            PackOptions::default(),
            &budget,
        ).unwrap();
        let bytes = writer.finish().unwrap().into_inner();

        let mut reader = PackageReaderV2::from_reader(Cursor::new(bytes)).unwrap();
        let table = reader.load_chunk_table(ResourceId(9), &budget).unwrap();
        assert!(table.is_empty());
        let mut empty = [];
        let mut workspace = DecompressionWorkspace::try_new(&budget, 0, 0).unwrap();
        let stats = reader.read_decoded_range(&table, 0, &mut empty, &mut workspace).unwrap();
        assert_eq!(stats, DecodedRangeStats { bytes_written: 0, chunks_decoded: 0, cache_hits: 0, cache_insertions: 0 });
    }
}
