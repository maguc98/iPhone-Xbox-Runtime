//! Validated in-memory tables for independently compressed resource chunks.
//!
//! Chunk tables are supplied by a future package-format adapter; this module
//! validates their ranges before any chunk is read. It does not define the
//! serialized IXRP v2 representation.

use ixr_memory::{MemoryBudget, MemoryReservation, ReserveError};
use crate::ResourceId;

pub const MAX_RESOURCE_CHUNKS: usize = 65_536;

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