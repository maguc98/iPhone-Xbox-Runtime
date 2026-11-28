//! Validated in-memory tables for independently compressed resource chunks.
//!
//! Chunk tables are supplied by a future package-format adapter; this module
//! validates their ranges before any chunk is read. It does not define the
//! serialized IXRP v2 representation.

use ixr_memory::{MemoryBudget, MemoryReservation, ReserveError};
use crate::ResourceId;

pub const MAX_RESOURCE_CHUNKS: usize = 65_536;

/// Stable sidecar record format for one resource's independently compressed chunks.
/// This record is not yet embedded in the IXRP package index.
pub const SERIALIZED_CHUNK_TABLE_MAGIC: [u8; 4] = *b"IXCT";
pub const SERIALIZED_CHUNK_TABLE_VERSION: u16 = 1;
pub const SERIALIZED_CHUNK_TABLE_HEADER_SIZE: usize = 40;
pub const SERIALIZED_CHUNK_DESCRIPTOR_SIZE: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceCodec {
    Stored,
    Zlib,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkDescriptor {
    pub compressed_offset: u64,
    pub compressed_size: u32,
    pub decoded_offset: u64,
    pub decoded_size: u32,
    pub codec: ResourceCodec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkTableError {
    TooManyChunks { count: usize, maximum: usize },
    EmptyTableForNonEmptyResource,
    NonEmptyTableForEmptyResource,
    ZeroLengthChunk { index: usize },
    CompressedRangesNotContiguous { index: usize, expected: u64, actual: u64 },
    DecodedRangesNotContiguous { index: usize, expected: u64, actual: u64 },
    StoredSizeMismatch { index: usize, compressed: u32, decoded: u32 },
    ArithmeticOverflow,
    IncompleteCoverage { compressed: u64, decoded: u64 },
    MemoryBudget(ReserveError),
    AllocationFailed { bytes: usize },
}

impl std::fmt::Display for ChunkTableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for ChunkTableError {}

/// Errors while reading or writing the stable IXCT v1 chunk-table record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkTableFormatError {
    InvalidMagic,
    UnsupportedVersion(u16),
    NonZeroReservedFields,
    LengthMismatch { expected: usize, actual: usize },
    SizeOverflow,
    UnknownCodec { index: usize, value: u8 },
    Table(ChunkTableError),
}

impl std::fmt::Display for ChunkTableFormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for ChunkTableFormatError {}


fn validate_descriptors(
    compressed_size: u64,
    decoded_size: u64,
    descriptors: &[ChunkDescriptor],
) -> Result<(), ChunkTableError> {
    if descriptors.len() > MAX_RESOURCE_CHUNKS {
        return Err(ChunkTableError::TooManyChunks {
            count: descriptors.len(),
            maximum: MAX_RESOURCE_CHUNKS,
        });
    }
    if compressed_size == 0 && decoded_size == 0 {
        if !descriptors.is_empty() {
            return Err(ChunkTableError::NonEmptyTableForEmptyResource);
        }
    } else if descriptors.is_empty() {
        return Err(ChunkTableError::EmptyTableForNonEmptyResource);
    }

    let mut expected_compressed = 0u64;
    let mut expected_decoded = 0u64;
    for (index, chunk) in descriptors.iter().enumerate() {
        if chunk.compressed_size == 0 || chunk.decoded_size == 0 {
            return Err(ChunkTableError::ZeroLengthChunk { index });
        }
        if chunk.compressed_offset != expected_compressed {
            return Err(ChunkTableError::CompressedRangesNotContiguous {
                index, expected: expected_compressed, actual: chunk.compressed_offset,
            });
        }
        if chunk.decoded_offset != expected_decoded {
            return Err(ChunkTableError::DecodedRangesNotContiguous {
                index, expected: expected_decoded, actual: chunk.decoded_offset,
            });
        }
        if chunk.codec == ResourceCodec::Stored && chunk.compressed_size != chunk.decoded_size {
            return Err(ChunkTableError::StoredSizeMismatch {
                index, compressed: chunk.compressed_size, decoded: chunk.decoded_size,
            });
        }
        expected_compressed = expected_compressed
            .checked_add(u64::from(chunk.compressed_size))
            .ok_or(ChunkTableError::ArithmeticOverflow)?;
        expected_decoded = expected_decoded
            .checked_add(u64::from(chunk.decoded_size))
            .ok_or(ChunkTableError::ArithmeticOverflow)?;
        if expected_compressed > compressed_size || expected_decoded > decoded_size {
            return Err(ChunkTableError::IncompleteCoverage {
                compressed: expected_compressed, decoded: expected_decoded,
            });
        }
    }
    if expected_compressed != compressed_size || expected_decoded != decoded_size {
        return Err(ChunkTableError::IncompleteCoverage {
            compressed: expected_compressed, decoded: expected_decoded,
        });
    }
    Ok(())
}

/// Validated, budget-accounted chunk descriptors for one encoded resource.
#[derive(Debug)]
pub struct ChunkTable {
    resource_id: ResourceId,
    compressed_size: u64,
    decoded_size: u64,
    chunks: Vec<ChunkDescriptor>,
    _reservation: MemoryReservation,
}

impl ChunkTable {
    /// Creates a table whose chunks exactly and contiguously cover the encoded
    /// and decoded resource ranges. Descriptors must be sorted in file order.
    /// The table copies descriptors only after reserving their memory.
    pub fn try_new(
        budget: &MemoryBudget,
        resource_id: ResourceId,
        compressed_size: u64,
        decoded_size: u64,
        descriptors: &[ChunkDescriptor],
    ) -> Result<Self, ChunkTableError> {
        validate_descriptors(compressed_size, decoded_size, descriptors)?;

        let descriptor_bytes = descriptors
            .len()
            .checked_mul(std::mem::size_of::<ChunkDescriptor>())
            .ok_or(ChunkTableError::ArithmeticOverflow)?;
        let reservation_bytes = descriptor_bytes
            .checked_add(std::mem::size_of::<Self>() - std::mem::size_of::<Vec<ChunkDescriptor>>())
            .ok_or(ChunkTableError::ArithmeticOverflow)?;
        let reservation = budget
            .try_reserve(reservation_bytes)
            .map_err(ChunkTableError::MemoryBudget)?;

        let mut chunks = Vec::new();
        chunks
            .try_reserve_exact(descriptors.len())
            .map_err(|_| ChunkTableError::AllocationFailed { bytes: descriptor_bytes })?;
        chunks.extend_from_slice(descriptors);

        Ok(Self {
            resource_id,
            compressed_size,
            decoded_size,
            chunks,
            _reservation: reservation,
        })
    }

    /// Exact byte length of this table's stable IXCT v1 record.
    pub fn serialized_len(&self) -> Result<usize, ChunkTableFormatError> {
        self.chunks
            .len()
            .checked_mul(SERIALIZED_CHUNK_DESCRIPTOR_SIZE)
            .and_then(|bytes| bytes.checked_add(SERIALIZED_CHUNK_TABLE_HEADER_SIZE))
            .ok_or(ChunkTableFormatError::SizeOverflow)
    }

    /// Writes the table to a caller-owned buffer without allocating.
    /// The output must have exactly the length returned by serialized_len().
    /// Integer fields are little-endian and all reserved fields are zero.
    pub fn write_serialized(
        &self,
        output: &mut [u8],
    ) -> Result<(), ChunkTableFormatError> {
        let expected = self.serialized_len()?;
        if output.len() != expected {
            return Err(ChunkTableFormatError::LengthMismatch {
                expected,
                actual: output.len(),
            });
        }

        output.fill(0);
        output[0..4].copy_from_slice(&SERIALIZED_CHUNK_TABLE_MAGIC);
        output[4..6].copy_from_slice(&SERIALIZED_CHUNK_TABLE_VERSION.to_le_bytes());
        output[8..16].copy_from_slice(&self.resource_id.0.to_le_bytes());
        output[16..24].copy_from_slice(&self.compressed_size.to_le_bytes());
        output[24..32].copy_from_slice(&self.decoded_size.to_le_bytes());
        let count = u32::try_from(self.chunks.len())
            .map_err(|_| ChunkTableFormatError::SizeOverflow)?;
        output[32..36].copy_from_slice(&count.to_le_bytes());

        for (index, chunk) in self.chunks.iter().enumerate() {
            let start = SERIALIZED_CHUNK_TABLE_HEADER_SIZE
                + index * SERIALIZED_CHUNK_DESCRIPTOR_SIZE;
            let record = &mut output[start..start + SERIALIZED_CHUNK_DESCRIPTOR_SIZE];
            record[0..8].copy_from_slice(&chunk.compressed_offset.to_le_bytes());
            record[8..12].copy_from_slice(&chunk.compressed_size.to_le_bytes());
            record[12..20].copy_from_slice(&chunk.decoded_offset.to_le_bytes());
            record[20..24].copy_from_slice(&chunk.decoded_size.to_le_bytes());
            record[24] = match chunk.codec {
                ResourceCodec::Stored => 0,
                ResourceCodec::Zlib => 1,
            };
        }
        Ok(())
    }

    /// Parses an IXCT v1 table directly into budgeted storage.
    /// Header/count/length validation happens before descriptor allocation.
    /// The descriptor vector is reserved against the shared budget first.
    pub fn parse_serialized(
        budget: &MemoryBudget,
        input: &[u8],
    ) -> Result<Self, ChunkTableFormatError> {
        if input.len() < SERIALIZED_CHUNK_TABLE_HEADER_SIZE {
            return Err(ChunkTableFormatError::LengthMismatch {
                expected: SERIALIZED_CHUNK_TABLE_HEADER_SIZE,
                actual: input.len(),
            });
        }
        if input[0..4] != SERIALIZED_CHUNK_TABLE_MAGIC {
            return Err(ChunkTableFormatError::InvalidMagic);
        }
        let version = u16::from_le_bytes([input[4], input[5]]);
        if version != SERIALIZED_CHUNK_TABLE_VERSION {
            return Err(ChunkTableFormatError::UnsupportedVersion(version));
        }
        if input[6..8].iter().any(|byte| *byte != 0)
            || input[36..40].iter().any(|byte| *byte != 0)
        {
            return Err(ChunkTableFormatError::NonZeroReservedFields);
        }

        let resource_id = ResourceId(u64::from_le_bytes(
            input[8..16].try_into().expect("validated fixed header length"),
        ));
        let compressed_size = u64::from_le_bytes(
            input[16..24].try_into().expect("validated fixed header length"),
        );
        let decoded_size = u64::from_le_bytes(
            input[24..32].try_into().expect("validated fixed header length"),
        );
        let count = u32::from_le_bytes(
            input[32..36].try_into().expect("validated fixed header length"),
        ) as usize;

        if count > MAX_RESOURCE_CHUNKS {
            return Err(ChunkTableFormatError::Table(ChunkTableError::TooManyChunks {
                count,
                maximum: MAX_RESOURCE_CHUNKS,
            }));
        }
        let expected_len = count
            .checked_mul(SERIALIZED_CHUNK_DESCRIPTOR_SIZE)
            .and_then(|bytes| bytes.checked_add(SERIALIZED_CHUNK_TABLE_HEADER_SIZE))
            .ok_or(ChunkTableFormatError::SizeOverflow)?;
        if input.len() != expected_len {
            return Err(ChunkTableFormatError::LengthMismatch {
                expected: expected_len,
                actual: input.len(),
            });
        }

        let descriptor_bytes = count
            .checked_mul(std::mem::size_of::<ChunkDescriptor>())
            .ok_or(ChunkTableFormatError::SizeOverflow)?;
        let reservation_bytes = descriptor_bytes
            .checked_add(std::mem::size_of::<Self>() - std::mem::size_of::<Vec<ChunkDescriptor>>())
            .ok_or(ChunkTableFormatError::SizeOverflow)?;
        let reservation = budget
            .try_reserve(reservation_bytes)
            .map_err(|error| ChunkTableFormatError::Table(
                ChunkTableError::MemoryBudget(error),
            ))?;

        let mut chunks = Vec::new();
        chunks
            .try_reserve_exact(count)
            .map_err(|_| ChunkTableFormatError::Table(
                ChunkTableError::AllocationFailed { bytes: descriptor_bytes },
            ))?;

        for index in 0..count {
            let start = SERIALIZED_CHUNK_TABLE_HEADER_SIZE
                + index * SERIALIZED_CHUNK_DESCRIPTOR_SIZE;
            let record = &input[start..start + SERIALIZED_CHUNK_DESCRIPTOR_SIZE];
            if record[25..32].iter().any(|byte| *byte != 0) {
                return Err(ChunkTableFormatError::NonZeroReservedFields);
            }
            let codec = match record[24] {
                0 => ResourceCodec::Stored,
                1 => ResourceCodec::Zlib,
                value => return Err(ChunkTableFormatError::UnknownCodec { index, value }),
            };
            chunks.push(ChunkDescriptor {
                compressed_offset: u64::from_le_bytes(
                    record[0..8].try_into().expect("fixed descriptor width"),
                ),
                compressed_size: u32::from_le_bytes(
                    record[8..12].try_into().expect("fixed descriptor width"),
                ),
                decoded_offset: u64::from_le_bytes(
                    record[12..20].try_into().expect("fixed descriptor width"),
                ),
                decoded_size: u32::from_le_bytes(
                    record[20..24].try_into().expect("fixed descriptor width"),
                ),
                codec,
            });
        }

        validate_descriptors(compressed_size, decoded_size, &chunks)
            .map_err(ChunkTableFormatError::Table)?;

        Ok(Self {
            resource_id,
            compressed_size,
            decoded_size,
            chunks,
            _reservation: reservation,
        })
    }

    pub fn resource_id(&self) -> ResourceId { self.resource_id }
    pub fn compressed_size(&self) -> u64 { self.compressed_size }
    pub fn decoded_size(&self) -> u64 { self.decoded_size }
    pub fn len(&self) -> usize { self.chunks.len() }
    pub fn is_empty(&self) -> bool { self.chunks.is_empty() }
    pub fn reserved_bytes(&self) -> usize { self._reservation.bytes() }
    pub fn max_compressed_chunk_size(&self) -> usize {
        self.chunks.iter().map(|chunk| chunk.compressed_size as usize).max().unwrap_or(0)
    }
    pub fn max_decoded_chunk_size(&self) -> usize {
        self.chunks.iter().map(|chunk| chunk.decoded_size as usize).max().unwrap_or(0)
    }
    pub fn chunk(&self, index: usize) -> Option<ChunkDescriptor> { self.chunks.get(index).copied() }

    /// Finds the chunk containing a decoded-resource offset.
    pub fn chunk_for_decoded_offset(&self, offset: u64) -> Option<(usize, ChunkDescriptor)> {
        let index = self.chunks.partition_point(|chunk| {
            chunk.decoded_offset + u64::from(chunk.decoded_size) <= offset
        });
        let chunk = self.chunks.get(index).copied()?;
        let end = chunk.decoded_offset + u64::from(chunk.decoded_size);
        (offset >= chunk.decoded_offset && offset < end).then_some((index, chunk))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptors() -> [ChunkDescriptor; 2] {
        [
            ChunkDescriptor {
                compressed_offset: 0, compressed_size: 8,
                decoded_offset: 0, decoded_size: 16, codec: ResourceCodec::Zlib,
            },
            ChunkDescriptor {
                compressed_offset: 8, compressed_size: 4,
                decoded_offset: 16, decoded_size: 4, codec: ResourceCodec::Stored,
            },
        ]
    }

    #[test]
    fn serialized_chunk_table_round_trips_with_bounded_budgeted_allocation() {
        let source_budget = MemoryBudget::new(1024);
        let source = ChunkTable::try_new(
            &source_budget, ResourceId(0xfeed), 12, 20, &descriptors(),
        ).unwrap();
        let mut encoded = vec![0u8; source.serialized_len().unwrap()];
        source.write_serialized(&mut encoded).unwrap();

        let target_budget = MemoryBudget::new(1024);
        let restored = ChunkTable::parse_serialized(&target_budget, &encoded).unwrap();
        assert_eq!(restored.resource_id(), ResourceId(0xfeed));
        assert_eq!(restored.compressed_size(), 12);
        assert_eq!(restored.decoded_size(), 20);
        assert_eq!(restored.len(), 2);
        assert_eq!(restored.chunk(0).unwrap(), descriptors()[0]);
        assert_eq!(restored.chunk(1).unwrap(), descriptors()[1]);
        assert_eq!(target_budget.used_bytes(), restored.reserved_bytes());
        drop(restored);
        assert_eq!(target_budget.used_bytes(), 0);
    }

    #[test]
    fn serialized_chunk_table_rejects_invalid_magic_version_and_reserved_bits() {
        let budget = MemoryBudget::new(1024);
        let source = ChunkTable::try_new(&budget, ResourceId(9), 12, 20, &descriptors()).unwrap();
        let mut encoded = vec![0u8; source.serialized_len().unwrap()];
        source.write_serialized(&mut encoded).unwrap();

        let mut bad = encoded.clone();
        bad[0] = b'X';
        assert_eq!(
            ChunkTable::parse_serialized(&budget, &bad).unwrap_err(),
            ChunkTableFormatError::InvalidMagic,
        );

        let mut bad = encoded.clone();
        bad[4..6].copy_from_slice(&2u16.to_le_bytes());
        assert_eq!(
            ChunkTable::parse_serialized(&budget, &bad).unwrap_err(),
            ChunkTableFormatError::UnsupportedVersion(2),
        );

        let mut bad = encoded;
        bad[6] = 1;
        assert_eq!(
            ChunkTable::parse_serialized(&budget, &bad).unwrap_err(),
            ChunkTableFormatError::NonZeroReservedFields,
        );
    }

    #[test]
    fn serialized_chunk_table_rejects_unknown_codec_and_trailing_bytes() {
        let budget = MemoryBudget::new(1024);
        let source = ChunkTable::try_new(&budget, ResourceId(9), 12, 20, &descriptors()).unwrap();
        let mut encoded = vec![0u8; source.serialized_len().unwrap()];
        source.write_serialized(&mut encoded).unwrap();

        let mut bad = encoded.clone();
        bad[SERIALIZED_CHUNK_TABLE_HEADER_SIZE + 24] = 9;
        assert_eq!(
            ChunkTable::parse_serialized(&budget, &bad).unwrap_err(),
            ChunkTableFormatError::UnknownCodec { index: 0, value: 9 },
        );

        encoded.push(0);
        assert!(matches!(
            ChunkTable::parse_serialized(&budget, &encoded),
            Err(ChunkTableFormatError::LengthMismatch { .. }),
        ));
    }

    #[test]
    fn serialized_chunk_table_reserves_budget_before_allocating_descriptors() {
        let source_budget = MemoryBudget::new(1024);
        let source = ChunkTable::try_new(
            &source_budget, ResourceId(9), 12, 20, &descriptors(),
        ).unwrap();
        let mut encoded = vec![0u8; source.serialized_len().unwrap()];
        source.write_serialized(&mut encoded).unwrap();

        let constrained_budget = MemoryBudget::new(1);
        assert!(matches!(
            ChunkTable::parse_serialized(&constrained_budget, &encoded),
            Err(ChunkTableFormatError::Table(ChunkTableError::MemoryBudget(_))),
        ));
        assert_eq!(constrained_budget.used_bytes(), 0);
        assert_eq!(constrained_budget.peak_bytes(), 0);
    }

    #[test]
    fn serialized_chunk_table_rejects_discontinuous_ranges() {
        let source_budget = MemoryBudget::new(1024);
        let source = ChunkTable::try_new(
            &source_budget, ResourceId(9), 12, 20, &descriptors(),
        ).unwrap();
        let mut encoded = vec![0u8; source.serialized_len().unwrap()];
        source.write_serialized(&mut encoded).unwrap();
        let second = SERIALIZED_CHUNK_TABLE_HEADER_SIZE + SERIALIZED_CHUNK_DESCRIPTOR_SIZE;
        encoded[second..second + 8].copy_from_slice(&9u64.to_le_bytes());

        let parse_budget = MemoryBudget::new(1024);
        assert!(matches!(
            ChunkTable::parse_serialized(&parse_budget, &encoded),
            Err(ChunkTableFormatError::Table(
                ChunkTableError::CompressedRangesNotContiguous { index: 1, .. }
            )),
        ));
        assert_eq!(parse_budget.used_bytes(), 0);
    }

    #[test]
    fn validates_and_accounts_for_a_contiguous_mixed_codec_table() {
        let budget = MemoryBudget::new(1024);
        let table = ChunkTable::try_new(&budget, ResourceId(9), 12, 20, &descriptors()).unwrap();
        assert_eq!(table.len(), 2);
        assert_eq!(table.chunk(1).unwrap().codec, ResourceCodec::Stored);
        assert!(table.reserved_bytes() > 0);
        assert_eq!(budget.used_bytes(), table.reserved_bytes());
        drop(table);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn finds_chunk_by_decoded_offset() {
        let budget = MemoryBudget::new(1024);
        let table = ChunkTable::try_new(&budget, ResourceId(9), 12, 20, &descriptors()).unwrap();
        assert_eq!(table.chunk_for_decoded_offset(0).unwrap().0, 0);
        assert_eq!(table.chunk_for_decoded_offset(15).unwrap().0, 0);
        assert_eq!(table.chunk_for_decoded_offset(16).unwrap().0, 1);
        assert_eq!(table.chunk_for_decoded_offset(20), None);
    }

    #[test]
    fn rejects_compressed_or_decoded_gaps_and_overlaps() {
        let budget = MemoryBudget::new(1024);
        let mut bad = descriptors();
        bad[1].compressed_offset = 9;
        assert!(matches!(ChunkTable::try_new(&budget, ResourceId(1), 13, 20, &bad),
            Err(ChunkTableError::CompressedRangesNotContiguous { index: 1, .. })));

        let mut bad = descriptors();
        bad[1].decoded_offset = 15;
        assert!(matches!(ChunkTable::try_new(&budget, ResourceId(1), 12, 20, &bad),
            Err(ChunkTableError::DecodedRangesNotContiguous { index: 1, .. })));
    }

    #[test]
    fn rejects_invalid_stored_chunk_size_and_incomplete_coverage() {
        let budget = MemoryBudget::new(1024);
        let bad = [ChunkDescriptor {
            compressed_offset: 0, compressed_size: 4,
            decoded_offset: 0, decoded_size: 5, codec: ResourceCodec::Stored,
        }];
        assert!(matches!(ChunkTable::try_new(&budget, ResourceId(1), 4, 5, &bad),
            Err(ChunkTableError::StoredSizeMismatch { .. })));
        assert!(matches!(ChunkTable::try_new(&budget, ResourceId(1), 12, 21, &descriptors()),
            Err(ChunkTableError::IncompleteCoverage { .. })));
    }

    #[test]
    fn refuses_tables_that_exceed_shared_memory_budget() {
        let budget = MemoryBudget::new(1);
        assert!(matches!(ChunkTable::try_new(&budget, ResourceId(1), 12, 20, &descriptors()),
            Err(ChunkTableError::MemoryBudget(_))));
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn permits_empty_resource_only_with_empty_table() {
        let budget = MemoryBudget::new(64);
        let table = ChunkTable::try_new(&budget, ResourceId(1), 0, 0, &[]).unwrap();
        assert!(table.is_empty());
        assert!(matches!(ChunkTable::try_new(&budget, ResourceId(1), 1, 0, &[]),
            Err(ChunkTableError::EmptyTableForNonEmptyResource)));
    }
}