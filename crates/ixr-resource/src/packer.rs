//! Host-side, chunk-at-a-time resource packing.
//!
//! Each input chunk is compressed independently. Zlib is retained only when
//! it saves at least the configured number of bytes; otherwise the original
//! bytes are written unchanged. The writer never needs the entire resource
//! in memory, and the returned IXCT table describes the encoded payload.

use std::io::{self, Read, Write};

use flate2::{Compress, Compression, FlushCompress, Status};
use ixr_memory::{MemoryBudget, ReserveError};

use crate::chunks::{
    ChunkDescriptor, ChunkTable, ChunkTableError, ResourceCodec, MAX_RESOURCE_CHUNKS,
};
use crate::ResourceId;

pub const DEFAULT_PACK_CHUNK_SIZE: usize = 128 * 1024;
pub const MAX_PACK_CHUNK_SIZE: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackOptions {
    /// Decoded bytes per independently compressed chunk.
    pub chunk_size: usize,
    /// Zlib compression level in the inclusive range 0..=9.
    pub compression_level: u32,
    /// Compression must save at least this many bytes to be retained.
    pub min_savings_bytes: usize,
}

impl Default for PackOptions {
    fn default() -> Self {
        Self {
            chunk_size: DEFAULT_PACK_CHUNK_SIZE,
            compression_level: 6,
            min_savings_bytes: 16,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackStats {
    pub decoded_bytes: u64,
    pub encoded_bytes: u64,
    pub compressed_chunks: usize,
    pub stored_chunks: usize,
}

#[derive(Debug)]
pub struct PackedResource {
    pub table: ChunkTable,
    pub stats: PackStats,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackError {
    InvalidChunkSize { requested: usize, maximum: usize },
    InvalidCompressionLevel(u32),
    TooManyChunks { requested: usize, maximum: usize },
    SizeOverflow,
    AllocationFailed { requested_bytes: usize },
    MemoryBudget(ReserveError),
    Io(io::ErrorKind),
    CompressionFailed,
    ChunkTable(ChunkTableError),
}

impl std::fmt::Display for PackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for PackError {}

/// Packs exactly decoded_size bytes from input to output.
///
/// The encoded bytes are written sequentially to output, beginning at its
/// current position. Chunk offsets in the returned IXCT table are relative to
/// the beginning of this resource payload. The function uses a single bounded
/// input buffer and a single bounded compression-output buffer, then drops
/// both before allocating the returned, budget-accounted chunk table.
///
/// This is a host-side packer for IXR's own resource format. It does not
/// interpret or convert any proprietary game archive format.
pub fn pack_resource<R: Read, W: Write>(
    resource_id: ResourceId,
    input: &mut R,
    output: &mut W,
    decoded_size: u64,
    options: PackOptions,
    budget: &MemoryBudget,
) -> Result<PackedResource, PackError> {
    if options.chunk_size == 0 || options.chunk_size > MAX_PACK_CHUNK_SIZE {
        return Err(PackError::InvalidChunkSize {
            requested: options.chunk_size,
            maximum: MAX_PACK_CHUNK_SIZE,
        });
    }
    if options.compression_level > 9 {
        return Err(PackError::InvalidCompressionLevel(options.compression_level));
    }

    let chunk_count_u64 = if decoded_size == 0 {
        0
    } else {
        decoded_size
            .checked_add(options.chunk_size as u64 - 1)
            .ok_or(PackError::SizeOverflow)?
            / options.chunk_size as u64
    };
    let chunk_count = usize::try_from(chunk_count_u64).map_err(|_| PackError::SizeOverflow)?;
    if chunk_count > MAX_RESOURCE_CHUNKS {
        return Err(PackError::TooManyChunks {
            requested: chunk_count,
            maximum: MAX_RESOURCE_CHUNKS,
        });
    }

    if decoded_size == 0 {
        let table = ChunkTable::try_new(budget, resource_id, 0, 0, &[])
            .map_err(PackError::ChunkTable)?;
        return Ok(PackedResource {
            table,
            stats: PackStats {
                decoded_bytes: 0,
                encoded_bytes: 0,
                compressed_chunks: 0,
                stored_chunks: 0,
            },
        });
    }

    // zlib's deflateBound growth is small; this extra margin keeps the fixed
    // output slice conservative while remaining bounded.
    let compression_capacity = options.chunk_size
        .checked_add(options.chunk_size / 4096)
        .and_then(|size| size.checked_add(options.chunk_size / 16384))
        .and_then(|size| size.checked_add(64))
        .ok_or(PackError::SizeOverflow)?;
    let scratch_bytes = options.chunk_size
        .checked_add(compression_capacity)
        .ok_or(PackError::SizeOverflow)?;
    let scratch_reservation = budget
        .try_reserve(scratch_bytes)
        .map_err(PackError::MemoryBudget)?;

    let mut input_buffer = Vec::new();
    input_buffer
        .try_reserve_exact(options.chunk_size)
        .map_err(|_| PackError::AllocationFailed {
            requested_bytes: options.chunk_size,
        })?;
    input_buffer.resize(options.chunk_size, 0);

    let mut compressed_buffer = Vec::new();
    compressed_buffer
        .try_reserve_exact(compression_capacity)
        .map_err(|_| PackError::AllocationFailed {
            requested_bytes: compression_capacity,
        })?;
    compressed_buffer.resize(compression_capacity, 0);

    let descriptor_allocation_bytes = chunk_count
        .checked_mul(std::mem::size_of::<ChunkDescriptor>())
        .ok_or(PackError::SizeOverflow)?;
    let mut descriptors = Vec::new();
    descriptors
        .try_reserve_exact(chunk_count)
        .map_err(|_| PackError::AllocationFailed {
            requested_bytes: descriptor_allocation_bytes,
        })?;

    let mut decoded_offset = 0u64;
    let mut encoded_offset = 0u64;
    let mut compressed_chunks = 0usize;
    let mut stored_chunks = 0usize;

    for _ in 0..chunk_count {
        let remaining = decoded_size
            .checked_sub(decoded_offset)
            .ok_or(PackError::SizeOverflow)?;
        let chunk_len = usize::try_from(remaining.min(options.chunk_size as u64))
            .map_err(|_| PackError::SizeOverflow)?;
        input
            .read_exact(&mut input_buffer[..chunk_len])
            .map_err(|error| PackError::Io(error.kind()))?;

        let mut compressor = Compress::new(Compression::new(options.compression_level), true);
        compressed_buffer.fill(0);
        let status = compressor
            .compress(
                &input_buffer[..chunk_len],
                &mut compressed_buffer,
                FlushCompress::Finish,
            )
            .map_err(|_| PackError::CompressionFailed)?;
        let compressed_len = usize::try_from(compressor.total_out())
            .map_err(|_| PackError::SizeOverflow)?;

        let use_compressed = status == Status::StreamEnd
            && compressed_len <= compression_capacity
            && compressed_len
                .checked_add(options.min_savings_bytes)
                .is_some_and(|candidate| candidate < chunk_len);

        let (codec, encoded_len) = if use_compressed {
            output
                .write_all(&compressed_buffer[..compressed_len])
                .map_err(|error| PackError::Io(error.kind()))?;
            compressed_chunks += 1;
            (ResourceCodec::Zlib, compressed_len)
        } else {
            output
                .write_all(&input_buffer[..chunk_len])
                .map_err(|error| PackError::Io(error.kind()))?;
            stored_chunks += 1;
            (ResourceCodec::Stored, chunk_len)
        };

        let encoded_len_u32 = u32::try_from(encoded_len).map_err(|_| PackError::SizeOverflow)?;
        let decoded_len_u32 = u32::try_from(chunk_len).map_err(|_| PackError::SizeOverflow)?;
        descriptors.push(ChunkDescriptor {
            compressed_offset: encoded_offset,
            compressed_size: encoded_len_u32,
            decoded_offset,
            decoded_size: decoded_len_u32,
            codec,
        });

        encoded_offset = encoded_offset
            .checked_add(encoded_len as u64)
            .ok_or(PackError::SizeOverflow)?;
        decoded_offset = decoded_offset
            .checked_add(chunk_len as u64)
            .ok_or(PackError::SizeOverflow)?;
    }

    output.flush().map_err(|error| PackError::Io(error.kind()))?;

    // Release chunk-sized scratch memory before the table reserves its retained
    // descriptors against the same budget.
    drop(input_buffer);
    drop(compressed_buffer);
    drop(scratch_reservation);

    let table = ChunkTable::try_new(
        budget,
        resource_id,
        encoded_offset,
        decoded_size,
        &descriptors,
    )
    .map_err(PackError::ChunkTable)?;
    drop(descriptors);

    Ok(PackedResource {
        table,
        stats: PackStats {
            decoded_bytes: decoded_size,
            encoded_bytes: encoded_offset,
            compressed_chunks,
            stored_chunks,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunks::SERIALIZED_CHUNK_TABLE_HEADER_SIZE;
    use crate::codec::decode_zlib;
    use std::io::Cursor;

    fn unpack_for_test(packed: &PackedResource, payload: &[u8]) -> Vec<u8> {
        let mut decoded = Vec::new();
        for index in 0..packed.table.len() {
            let chunk = packed.table.chunk(index).unwrap();
            let start = chunk.compressed_offset as usize;
            let end = start + chunk.compressed_size as usize;
            let encoded = &payload[start..end];
            let mut output = vec![0u8; chunk.decoded_size as usize];
            match chunk.codec {
                ResourceCodec::Stored => output.copy_from_slice(encoded),
                ResourceCodec::Zlib => {
                    let written = decode_zlib(encoded, &mut output).unwrap();
                    assert_eq!(written, output.len());
                }
            }
            decoded.extend_from_slice(&output);
        }
        decoded
    }

    #[test]
    fn compresses_repetitive_data_in_independent_chunks() {
        let source = vec![b'A'; 48 * 1024];
        let mut input = Cursor::new(source.clone());
        let mut payload = Vec::new();
        let budget = MemoryBudget::new(1024 * 1024);
        let packed = pack_resource(
            ResourceId(101),
            &mut input,
            &mut payload,
            source.len() as u64,
            PackOptions { chunk_size: 8 * 1024, ..PackOptions::default() },
            &budget,
        ).unwrap();

        assert!(packed.stats.compressed_chunks > 0);
        assert!(packed.stats.encoded_bytes < packed.stats.decoded_bytes);
        assert_eq!(packed.table.len(), 6);
        assert_eq!(unpack_for_test(&packed, &payload), source);

        let mut serialized = vec![0u8; packed.table.serialized_len().unwrap()];
        packed.table.write_serialized(&mut serialized).unwrap();
        assert_eq!(serialized.len(), SERIALIZED_CHUNK_TABLE_HEADER_SIZE
            + packed.table.len() * crate::chunks::SERIALIZED_CHUNK_DESCRIPTOR_SIZE);
    }

    #[test]
    fn stores_incompressible_data_when_zlib_would_not_save_space() {
        let source: Vec<u8> = (0..32_768usize)
            .scan(0x1234_5678u32, |state, _| {
                *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                Some((*state >> 24) as u8)
            })
            .collect();
        let mut input = Cursor::new(source.clone());
        let mut payload = Vec::new();
        let budget = MemoryBudget::new(1024 * 1024);
        let packed = pack_resource(
            ResourceId(202),
            &mut input,
            &mut payload,
            source.len() as u64,
            PackOptions { chunk_size: 8 * 1024, ..PackOptions::default() },
            &budget,
        ).unwrap();

        assert_eq!(packed.stats.compressed_chunks, 0);
        assert_eq!(packed.stats.stored_chunks, 4);
        assert_eq!(packed.stats.encoded_bytes, packed.stats.decoded_bytes);
        assert_eq!(unpack_for_test(&packed, &payload), source);
    }

    #[test]
    fn rejects_chunk_sizes_above_the_bounded_packer_limit() {
        let budget = MemoryBudget::new(usize::MAX);
        let mut input = Cursor::new(Vec::<u8>::new());
        let mut output = Vec::new();
        assert!(matches!(
            pack_resource(
                ResourceId(1), &mut input, &mut output, 0,
                PackOptions { chunk_size: MAX_PACK_CHUNK_SIZE + 1, ..PackOptions::default() },
                &budget,
            ),
            Err(PackError::InvalidChunkSize { .. }),
        ));
    }

    #[test]
    fn refuses_scratch_allocation_when_budget_is_too_small() {
        let budget = MemoryBudget::new(1024);
        let mut input = Cursor::new(vec![0u8; 16]);
        let mut output = Vec::new();
        assert!(matches!(
            pack_resource(
                ResourceId(1), &mut input, &mut output, 16,
                PackOptions { chunk_size: 1024, ..PackOptions::default() },
                &budget,
            ),
            Err(PackError::MemoryBudget(_)),
        ));
        assert!(output.is_empty());
    }

    #[test]
    fn empty_resources_produce_empty_chunk_tables() {
        let budget = MemoryBudget::new(1024);
        let mut input = Cursor::new(Vec::<u8>::new());
        let mut output = Vec::new();
        let packed = pack_resource(
            ResourceId(3), &mut input, &mut output, 0, PackOptions::default(), &budget,
        ).unwrap();
        assert_eq!(packed.stats.encoded_bytes, 0);
        assert_eq!(packed.table.len(), 0);
        assert!(output.is_empty());
    }
}
