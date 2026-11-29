//! Loader validation and bounded resource-streaming integration.

pub mod pe;
pub mod rpf9;
pub mod rpf9_scan;

use ixr_resource::{
    codec::{decode_zlib, ZlibError},
    chunks::{ChunkTable, ResourceCodec},
    decompression::DecompressionWorkspace,
    stream::{PackageReader, StreamDecodeError, StreamError},
    ChunkCache, ResourceId,
};
use std::io::{Read, Seek};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidationStatus { Unchecked, Valid, Invalid }

/// Result of a cache-aware resource range read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CachedRead {
    pub bytes_read: usize,
    pub cache_hit: bool,
    pub cache_inserted: bool,
}

/// Result of loading one independently compressed zlib chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedCachedRead {
    pub decoded_bytes: usize,
    pub cache_hit: bool,
    pub cache_inserted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CachedDecodeError {
    Stream(StreamDecodeError<ZlibError>),
    OutputBufferTooSmall { required_bytes: usize, supplied_bytes: usize },
    WorkspaceRequired,
    WorkspaceTooSmall {
        required_input: usize,
        input_capacity: usize,
        required_output: usize,
        output_capacity: usize,
    },
    DecodedSizeMismatch { expected_bytes: usize, actual_bytes: usize },
    ChunkIndexOutOfBounds { index: usize },
    DecodedRangeOutOfBounds { offset: u64, length: usize, resource_size: u64 },
}

/// Loads one zlib-wrapped DEFLATE chunk, caching decoded bytes by
/// (resource ID, resource-relative chunk offset).
///
/// The workspace and cache share one MemoryBudget. output is caller-owned.
/// A cache hit skips file I/O and decompression; cache pressure is non-fatal.
pub fn read_zlib_chunk_cached<R: Read + Seek>(
    reader: &mut PackageReader<R>,
    cache: &mut ChunkCache,
    id: ResourceId,
    relative_offset: u64,
    compressed_len: usize,
    workspace: &mut DecompressionWorkspace,
    output: &mut [u8],
) -> Result<DecodedCachedRead, CachedDecodeError> {
    read_zlib_chunk_cached_inner(
        reader, cache, id, relative_offset, compressed_len, None, workspace, output,
    )
}

fn read_zlib_chunk_cached_inner<R: Read + Seek>(
    reader: &mut PackageReader<R>,
    cache: &mut ChunkCache,
    id: ResourceId,
    relative_offset: u64,
    compressed_len: usize,
    expected_decoded_len: Option<usize>,
    workspace: &mut DecompressionWorkspace,
    output: &mut [u8],
) -> Result<DecodedCachedRead, CachedDecodeError> {
    if let Some(cached) = cache.get(id, relative_offset) {
        let required = cached.len();
        if expected_decoded_len.is_none_or(|expected| expected == required) {
            if required > output.len() {
                return Err(CachedDecodeError::OutputBufferTooSmall {
                    required_bytes: required,
                    supplied_bytes: output.len(),
                });
            }
            output[..required].copy_from_slice(cached);
            return Ok(DecodedCachedRead {
                decoded_bytes: required,
                cache_hit: true,
                cache_inserted: false,
            });
        }
        // A different codec/chunk layout may have occupied the same key.
        // Treat the mismatched entry as a miss and replace it only on success.
    }

    let decoded = reader
        .read_and_decode(id, relative_offset, compressed_len, workspace, decode_zlib)
        .map_err(CachedDecodeError::Stream)?;
    let required = decoded.len();
    if let Some(expected) = expected_decoded_len {
        if required != expected {
            return Err(CachedDecodeError::DecodedSizeMismatch {
                expected_bytes: expected,
                actual_bytes: required,
            });
        }
    }
    if required > output.len() {
        return Err(CachedDecodeError::OutputBufferTooSmall {
            required_bytes: required,
            supplied_bytes: output.len(),
        });
    }

    output[..required].copy_from_slice(decoded);
    let cache_inserted = cache.insert_copy(id, relative_offset, &output[..required]);
    Ok(DecodedCachedRead {
        decoded_bytes: required,
        cache_hit: false,
        cache_inserted,
    })
}

/// Loads one validated chunk descriptor. Zlib chunks use bounded decompression;
/// Stored chunks are copied directly to the caller buffer. Both cache decoded
/// bytes under the resource ID and compressed resource-relative offset.
pub fn read_chunk_cached<R: Read + Seek>(
    reader: &mut PackageReader<R>,
    cache: &mut ChunkCache,
    table: &ChunkTable,
    chunk_index: usize,
    workspace: Option<&mut DecompressionWorkspace>,
    output: &mut [u8],
) -> Result<DecodedCachedRead, CachedDecodeError> {
    let chunk = table.chunk(chunk_index)
        .ok_or(CachedDecodeError::ChunkIndexOutOfBounds { index: chunk_index })?;
    let compressed_len = chunk.compressed_size as usize;
    let decoded_len = chunk.decoded_size as usize;
    let id = table.resource_id();

    if decoded_len > output.len() {
        return Err(CachedDecodeError::OutputBufferTooSmall {
            required_bytes: decoded_len,
            supplied_bytes: output.len(),
        });
    }

    match chunk.codec {
        ResourceCodec::Zlib => {
            let workspace = workspace.ok_or(CachedDecodeError::WorkspaceRequired)?;
            if compressed_len > workspace.input_capacity()
                || decoded_len > workspace.output_capacity()
            {
                return Err(CachedDecodeError::WorkspaceTooSmall {
                    required_input: compressed_len,
                    input_capacity: workspace.input_capacity(),
                    required_output: decoded_len,
                    output_capacity: workspace.output_capacity(),
                });
            }
            read_zlib_chunk_cached_inner(
                reader, cache, id, chunk.compressed_offset, compressed_len,
                Some(decoded_len), workspace, output,
            )
        }
        ResourceCodec::Stored => {
            if let Some(cached) = cache.get(id, chunk.compressed_offset) {
                if cached.len() == decoded_len {
                    output[..decoded_len].copy_from_slice(cached);
                    return Ok(DecodedCachedRead {
                        decoded_bytes: decoded_len,
                        cache_hit: true,
                        cache_inserted: false,
                    });
                }
            }
            reader
                .read_range(id, chunk.compressed_offset, &mut output[..decoded_len])
                .map_err(|error| CachedDecodeError::Stream(
                    StreamDecodeError::Stream(error)
                ))?;
            let cache_inserted = cache.insert_copy(
                id, chunk.compressed_offset, &output[..decoded_len],
            );
            Ok(DecodedCachedRead {
                decoded_bytes: decoded_len,
                cache_hit: false,
                cache_inserted,
            })
        }
    }
}

/// Statistics for a decoded range assembled from one or more chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedRangeRead {
    pub bytes_read: usize,
    pub cache_hits: usize,
    pub cache_insertions: usize,
}

/// Reads an arbitrary decoded-resource range by scheduling only the chunks
/// that intersect it. Each cache miss reads and decodes a whole bounded chunk
/// into the shared workspace, copies only the requested segment to output,
/// and caches the decoded chunk. Cache hits skip both I/O and decoding.
pub fn read_decoded_range_cached<R: Read + Seek>(
    reader: &mut PackageReader<R>,
    cache: &mut ChunkCache,
    table: &ChunkTable,
    decoded_offset: u64,
    workspace: &mut DecompressionWorkspace,
    output: &mut [u8],
) -> Result<DecodedRangeRead, CachedDecodeError> {
    read_decoded_range_cached_scoped(reader, cache, 0, table, decoded_offset, workspace, output)
}

/// Package-scoped variant of decoded range loading. A namespace should remain
/// stable for a package during one Runtime lifetime (the Runtime uses its package index).
pub fn read_decoded_range_cached_scoped<R: Read + Seek>(
    reader: &mut PackageReader<R>,
    cache: &mut ChunkCache,
    namespace: u64,
    table: &ChunkTable,
    decoded_offset: u64,
    workspace: &mut DecompressionWorkspace,
    output: &mut [u8],
) -> Result<DecodedRangeRead, CachedDecodeError> {
    let end = decoded_offset
        .checked_add(output.len() as u64)
        .ok_or(CachedDecodeError::DecodedRangeOutOfBounds {
            offset: decoded_offset, length: output.len(), resource_size: table.decoded_size(),
        })?;
    if end > table.decoded_size() {
        return Err(CachedDecodeError::DecodedRangeOutOfBounds {
            offset: decoded_offset, length: output.len(), resource_size: table.decoded_size(),
        });
    }

    let mut cursor = decoded_offset;
    let mut output_at = 0usize;
    let mut cache_hits = 0usize;
    let mut cache_insertions = 0usize;

    while cursor < end {
        let (_, chunk) = table.chunk_for_decoded_offset(cursor)
            .ok_or(CachedDecodeError::DecodedRangeOutOfBounds {
                offset: cursor, length: 1, resource_size: table.decoded_size(),
            })?;
        let chunk_end = chunk.decoded_offset + u64::from(chunk.decoded_size);
        let segment_end = end.min(chunk_end);
        let segment_len = usize::try_from(segment_end - cursor)
            .map_err(|_| CachedDecodeError::DecodedRangeOutOfBounds {
                offset: cursor, length: output.len(), resource_size: table.decoded_size(),
            })?;
        let within_chunk = usize::try_from(cursor - chunk.decoded_offset)
            .map_err(|_| CachedDecodeError::DecodedRangeOutOfBounds {
                offset: cursor, length: output.len(), resource_size: table.decoded_size(),
            })?;
        let chunk_output_len = chunk.decoded_size as usize;
        let cache_key = chunk.compressed_offset;

        let cached_hit = if let Some(cached) = cache.get_scoped(namespace, table.resource_id(), cache_key) {
            if cached.len() == chunk_output_len {
                let cached_end = within_chunk + segment_len;
                output[output_at..output_at + segment_len]
                    .copy_from_slice(&cached[within_chunk..cached_end]);
                true
            } else {
                false
            }
        } else {
            false
        };

        if cached_hit {
            cache_hits += 1;
        } else {
            let compressed_len = chunk.compressed_size as usize;
            if compressed_len > workspace.input_capacity()
                || chunk_output_len > workspace.output_capacity()
            {
                return Err(CachedDecodeError::WorkspaceTooSmall {
                    required_input: compressed_len,
                    input_capacity: workspace.input_capacity(),
                    required_output: chunk_output_len,
                    output_capacity: workspace.output_capacity(),
                });
            }

            let decoder = |input: &[u8], decoded: &mut [u8]| {
                match chunk.codec {
                    ResourceCodec::Zlib => decode_zlib(input, decoded),
                    ResourceCodec::Stored => {
                        if input.len() > decoded.len() {
                            return Err(ZlibError::OutputBufferTooSmall);
                        }
                        decoded[..input.len()].copy_from_slice(input);
                        Ok(input.len())
                    }
                }
            };
            let decoded = reader
                .read_and_decode(table.resource_id(), chunk.compressed_offset, compressed_len, workspace, decoder)
                .map_err(CachedDecodeError::Stream)?;
            if decoded.len() != chunk_output_len {
                return Err(CachedDecodeError::DecodedSizeMismatch {
                    expected_bytes: chunk_output_len, actual_bytes: decoded.len(),
                });
            }

            let decoded_end = within_chunk + segment_len;
            output[output_at..output_at + segment_len]
                .copy_from_slice(&decoded[within_chunk..decoded_end]);
            if cache.insert_copy_scoped(namespace, table.resource_id(), cache_key, decoded) {
                cache_insertions += 1;
            }
        }

        cursor = segment_end;
        output_at += segment_len;
    }

    Ok(DecodedRangeRead {
        bytes_read: output_at,
        cache_hits,
        cache_insertions,
    })
}

/// Reads a bounded range into caller-owned memory, using the shared ChunkCache.
///
/// The caller controls allocation and peak output memory through `output`.
/// On a cache miss, the package is read directly into that buffer. The cache
/// stores a copy and accounts for it against the runtime MemoryBudget. Cache
/// pressure is non-fatal: the requested read succeeds even when the chunk
/// cannot be retained. Cache keys include namespace, resource ID, and relative
/// offset. The default wrapper uses namespace 0; Runtime uses package-specific
/// namespaces so identical IDs in separate packages cannot collide.
pub fn read_cached_range<R: Read + Seek>(
    reader: &mut PackageReader<R>,
    cache: &mut ChunkCache,
    id: ResourceId,
    relative_offset: u64,
    output: &mut [u8],
) -> Result<CachedRead, StreamError> {
    read_cached_range_scoped(reader, cache, 0, id, relative_offset, output)
}

/// Reads a bounded range in a package-specific cache namespace.
/// Range validation occurs before cache lookup, so cached bytes cannot make
/// an invalid package range appear valid.
pub fn read_cached_range_scoped<R: Read + Seek>(
    reader: &mut PackageReader<R>,
    cache: &mut ChunkCache,
    namespace: u64,
    id: ResourceId,
    relative_offset: u64,
    output: &mut [u8],
) -> Result<CachedRead, StreamError> {
    let entry = reader.entry(id)?;
    let relative_end = relative_offset
        .checked_add(output.len() as u64)
        .ok_or(StreamError::ArithmeticOverflow)?;
    if relative_end > entry.size {
        return Err(StreamError::RangeOutOfBounds);
    }
    if let Some(cached) = cache.get_scoped(namespace, id, relative_offset) {
        if cached.len() == output.len() {
            output.copy_from_slice(cached);
            return Ok(CachedRead {
                bytes_read: output.len(),
                cache_hit: true,
                cache_inserted: false,
            });
        }
    }

    let bytes_read = reader.read_range(id, relative_offset, output)?;
    let cache_inserted = cache.insert_copy_scoped(namespace, id, relative_offset, output);
    Ok(CachedRead {
        bytes_read,
        cache_hit: false,
        cache_inserted,
    })}

#[cfg(test)]
mod tests {
    use super::*;
    use ixr_memory::MemoryBudget;
    use ixr_resource::{HEADER_SIZE, INDEX_ENTRY_SIZE, PACKAGE_MAGIC, PACKAGE_VERSION};
    use std::io::Cursor;

    fn fixture() -> Vec<u8> {
        let payload = b"0123456789ABCDEF";
        let index_at = HEADER_SIZE;
        let payload_at = index_at + INDEX_ENTRY_SIZE;
        let mut bytes = vec![0u8; payload_at + payload.len()];
        bytes[..4].copy_from_slice(&PACKAGE_MAGIC);
        bytes[4..6].copy_from_slice(&PACKAGE_VERSION.to_le_bytes());
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&(index_at as u32).to_le_bytes());
        bytes[index_at..index_at + 8].copy_from_slice(&42u64.to_le_bytes());
        bytes[index_at + 8..index_at + 16].copy_from_slice(&(payload_at as u64).to_le_bytes());
        bytes[index_at + 16..index_at + 24].copy_from_slice(&(payload.len() as u64).to_le_bytes());
        bytes[payload_at..].copy_from_slice(payload);
        bytes
    }

    #[test]
    fn cache_miss_streams_into_caller_buffer_and_caches_copy() {
        let mut reader = PackageReader::from_reader(Cursor::new(fixture())).unwrap();
        let budget = MemoryBudget::new(16);
        let mut cache = ChunkCache::with_budget(16, budget.clone());
        let mut output = [0u8; 4];

        let first = read_cached_range(&mut reader, &mut cache, ResourceId(42), 4, &mut output).unwrap();
        assert_eq!(output, *b"4567");
        assert_eq!(first, CachedRead { bytes_read: 4, cache_hit: false, cache_inserted: true });
        assert_eq!(budget.used_bytes(), 4);
    }

    #[test]
    fn repeated_range_is_served_from_cache() {
        let mut reader = PackageReader::from_reader(Cursor::new(fixture())).unwrap();
        let mut cache = ChunkCache::new(16);
        let mut output = [0u8; 4];
        read_cached_range(&mut reader, &mut cache, ResourceId(42), 0, &mut output).unwrap();
        output.fill(0);
        let second = read_cached_range(&mut reader, &mut cache, ResourceId(42), 0, &mut output).unwrap();
        assert_eq!(output, *b"0123");
        assert_eq!(second, CachedRead { bytes_read: 4, cache_hit: true, cache_inserted: false });
    }

    #[test]
    fn scoped_range_cache_keeps_same_ids_from_different_packages_separate() {
        let mut reader_a = PackageReader::from_reader(Cursor::new(fixture())).unwrap();
        let mut bytes_b = fixture();
        let payload_at = HEADER_SIZE + INDEX_ENTRY_SIZE;
        bytes_b[payload_at..payload_at + 16].copy_from_slice(b"abcdefghijklmnop");
        let mut reader_b = PackageReader::from_reader(Cursor::new(bytes_b)).unwrap();
        let mut cache = ChunkCache::new(32);
        let mut output_a = [0u8; 4];
        let mut output_b = [0u8; 4];

        let first = read_cached_range_scoped(&mut reader_a, &mut cache, 100, ResourceId(42), 0, &mut output_a).unwrap();
        let second = read_cached_range_scoped(&mut reader_b, &mut cache, 200, ResourceId(42), 0, &mut output_b).unwrap();
        assert_eq!(&output_a, b"0123");
        assert_eq!(&output_b, b"abcd");
        assert!(!first.cache_hit);
        assert!(!second.cache_hit);
        assert_eq!(cache.entry_count(), 2);

        output_b.fill(0);
        let repeat = read_cached_range_scoped(&mut reader_b, &mut cache, 200, ResourceId(42), 0, &mut output_b).unwrap();
        assert_eq!(&output_b, b"abcd");
        assert!(repeat.cache_hit);
    }

    #[test]
    fn scoped_range_read_validates_bounds_before_cache_lookup() {
        let mut reader = PackageReader::from_reader(Cursor::new(fixture())).unwrap();
        let mut cache = ChunkCache::new(32);
        assert!(cache.insert_copy_scoped(55, ResourceId(42), 32, b"fake"));
        let mut output = [0u8; 4];
        assert!(matches!(
            read_cached_range_scoped(&mut reader, &mut cache, 55, ResourceId(42), 32, &mut output),
            Err(StreamError::RangeOutOfBounds)
        ));
    }

    #[test]
    fn cache_pressure_does_not_fail_streaming_read() {
        let mut reader = PackageReader::from_reader(Cursor::new(fixture())).unwrap();
        let mut cache = ChunkCache::new(2);
        let mut output = [0u8; 4];
        let result = read_cached_range(&mut reader, &mut cache, ResourceId(42), 0, &mut output).unwrap();
        assert_eq!(output, *b"0123");
        assert_eq!(result, CachedRead { bytes_read: 4, cache_hit: false, cache_inserted: false });
        assert_eq!(cache.used_bytes(), 0);
    }

    const ZLIB_HELLO: [u8; 28] = [
        0x78, 0xda, 0xf3, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0x48, 0x2b, 0xca, 0xcf,
        0x55, 0xf0, 0x8c, 0x08, 0x52, 0xa8, 0xca, 0xc9, 0x4c, 0x52, 0x04, 0x00,
        0x49, 0xc9, 0x06, 0xce,
    ];

    fn compressed_fixture() -> Vec<u8> {
        let index_at = HEADER_SIZE;
        let payload_at = index_at + INDEX_ENTRY_SIZE;
        let mut bytes = vec![0u8; payload_at + ZLIB_HELLO.len()];
        bytes[..4].copy_from_slice(&PACKAGE_MAGIC);
        bytes[4..6].copy_from_slice(&PACKAGE_VERSION.to_le_bytes());
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&(index_at as u32).to_le_bytes());
        bytes[index_at..index_at + 8].copy_from_slice(&55u64.to_le_bytes());
        bytes[index_at + 8..index_at + 16].copy_from_slice(&(payload_at as u64).to_le_bytes());
        bytes[index_at + 16..index_at + 24].copy_from_slice(&(ZLIB_HELLO.len() as u64).to_le_bytes());
        bytes[payload_at..].copy_from_slice(&ZLIB_HELLO);
        bytes
    }

    #[test]
    fn zlib_chunk_is_decoded_and_cached_for_repeated_reads() {
        let mut reader = PackageReader::from_reader(Cursor::new(compressed_fixture())).unwrap();
        let budget = MemoryBudget::new(256);
        let mut cache = ChunkCache::with_budget(64, budget.clone());
        let mut workspace = DecompressionWorkspace::try_new(&budget, 32, 64).unwrap();
        let mut output = [0u8; 64];

        let first = read_zlib_chunk_cached(
            &mut reader, &mut cache, ResourceId(55), 0, ZLIB_HELLO.len(),
            &mut workspace, &mut output,
        ).unwrap();
        assert_eq!(&output[..first.decoded_bytes], b"Hello from IXR zlib!");
        assert_eq!(first, DecodedCachedRead {
            decoded_bytes: 20, cache_hit: false, cache_inserted: true,
        });

        output.fill(0);
        let second = read_zlib_chunk_cached(
            &mut reader, &mut cache, ResourceId(55), 0, ZLIB_HELLO.len(),
            &mut workspace, &mut output,
        ).unwrap();
        assert_eq!(&output[..second.decoded_bytes], b"Hello from IXR zlib!");
        assert_eq!(second, DecodedCachedRead {
            decoded_bytes: 20, cache_hit: true, cache_inserted: false,
        });
        assert_eq!(cache.used_bytes(), 20);
        assert!(budget.used_bytes() >= 20);
    }

    #[test]
    fn zlib_chunk_cache_pressure_does_not_fail_the_decoded_read() {
        let mut reader = PackageReader::from_reader(Cursor::new(compressed_fixture())).unwrap();
        let budget = MemoryBudget::new(128);
        let mut cache = ChunkCache::with_budget(4, budget.clone());
        let mut workspace = DecompressionWorkspace::try_new(&budget, 32, 64).unwrap();
        let mut output = [0u8; 64];

        let result = read_zlib_chunk_cached(
            &mut reader, &mut cache, ResourceId(55), 0, ZLIB_HELLO.len(),
            &mut workspace, &mut output,
        ).unwrap();

        assert_eq!(&output[..result.decoded_bytes], b"Hello from IXR zlib!");
        assert!(!result.cache_hit);
        assert!(!result.cache_inserted);
        assert_eq!(cache.entry_count(), 0);
    }

    #[test]
    fn zlib_chunk_rejects_small_consumer_buffer_without_caching_partial_data() {
        let mut reader = PackageReader::from_reader(Cursor::new(compressed_fixture())).unwrap();
        let mut cache = ChunkCache::new(64);
        let budget = MemoryBudget::new(128);
        let mut workspace = DecompressionWorkspace::try_new(&budget, 32, 64).unwrap();
        let mut output = [0u8; 4];

        assert_eq!(
            read_zlib_chunk_cached(
                &mut reader, &mut cache, ResourceId(55), 0, ZLIB_HELLO.len(),
                &mut workspace, &mut output,
            ),
            Err(CachedDecodeError::OutputBufferTooSmall {
                required_bytes: 20, supplied_bytes: 4,
            })
        );
        assert_eq!(cache.entry_count(), 0);
    }

    #[test]
    fn chunk_table_drives_zlib_and_stored_reads_through_one_loader_api() {
        use ixr_resource::chunks::{ChunkDescriptor, ChunkTable, ResourceCodec};

        let compressed = ZLIB_HELLO;
        let stored = b"DATA";
        let mut payload = compressed.to_vec();
        payload.extend_from_slice(stored);
        let index_at = HEADER_SIZE;
        let payload_at = index_at + INDEX_ENTRY_SIZE;
        let mut package = vec![0u8; payload_at + payload.len()];
        package[..4].copy_from_slice(&PACKAGE_MAGIC);
        package[4..6].copy_from_slice(&PACKAGE_VERSION.to_le_bytes());
        package[8..12].copy_from_slice(&1u32.to_le_bytes());
        package[12..16].copy_from_slice(&(index_at as u32).to_le_bytes());
        package[index_at..index_at + 8].copy_from_slice(&77u64.to_le_bytes());
        package[index_at + 8..index_at + 16].copy_from_slice(&(payload_at as u64).to_le_bytes());
        package[index_at + 16..index_at + 24].copy_from_slice(&(payload.len() as u64).to_le_bytes());
        package[payload_at..].copy_from_slice(&payload);

        let mut reader = PackageReader::from_reader(Cursor::new(package)).unwrap();
        let budget = MemoryBudget::new(256);
        let mut cache = ChunkCache::with_budget(64, budget.clone());
        let mut workspace = DecompressionWorkspace::try_new(&budget, 32, 64).unwrap();
        let table = ChunkTable::try_new(
            &budget,
            ResourceId(77),
            (compressed.len() + stored.len()) as u64,
            24,
            &[
                ChunkDescriptor {
                    compressed_offset: 0, compressed_size: compressed.len() as u32,
                    decoded_offset: 0, decoded_size: 20, codec: ResourceCodec::Zlib,
                },
                ChunkDescriptor {
                    compressed_offset: compressed.len() as u64, compressed_size: 4,
                    decoded_offset: 20, decoded_size: 4, codec: ResourceCodec::Stored,
                },
            ],
        ).unwrap();

        let mut output = [0u8; 64];
        let first = read_chunk_cached(
            &mut reader, &mut cache, &table, 0, Some(&mut workspace), &mut output,
        ).unwrap();
        assert_eq!(first.decoded_bytes, 20);
        assert_eq!(&output[..20], b"Hello from IXR zlib!");

        let second = read_chunk_cached(
            &mut reader, &mut cache, &table, 1, None, &mut output,
        ).unwrap();
        assert_eq!(second.decoded_bytes, 4);
        assert_eq!(&output[..4], b"DATA");

        let repeated = read_chunk_cached(
            &mut reader, &mut cache, &table, 0, Some(&mut workspace), &mut output,
        ).unwrap();
        assert!(repeated.cache_hit);
        assert_eq!(&output[..20], b"Hello from IXR zlib!");
    }

    #[test]
    fn chunk_loader_rejects_descriptor_size_mismatch_without_caching() {
        use ixr_resource::chunks::{ChunkDescriptor, ChunkTable, ResourceCodec};

        let mut reader = PackageReader::from_reader(Cursor::new(compressed_fixture())).unwrap();
        let budget = MemoryBudget::new(256);
        let mut cache = ChunkCache::with_budget(64, budget.clone());
        let mut workspace = DecompressionWorkspace::try_new(&budget, 32, 64).unwrap();
        let table = ChunkTable::try_new(
            &budget, ResourceId(55), ZLIB_HELLO.len() as u64, 21,
            &[ChunkDescriptor {
                compressed_offset: 0, compressed_size: ZLIB_HELLO.len() as u32,
                decoded_offset: 0, decoded_size: 21, codec: ResourceCodec::Zlib,
            }],
        ).unwrap();
        let mut output = [0u8; 64];

        assert_eq!(
            read_chunk_cached(&mut reader, &mut cache, &table, 0, Some(&mut workspace), &mut output),
            Err(CachedDecodeError::DecodedSizeMismatch { expected_bytes: 21, actual_bytes: 20 }),
        );
        assert_eq!(cache.entry_count(), 0);
    }

    #[test]
    fn decoded_range_scheduler_reads_only_required_blocks_and_reuses_lru_cache() {
        use ixr_resource::chunks::{ChunkDescriptor, ChunkTable, ResourceCodec};

        let compressed = ZLIB_HELLO;
        let stored = b"DATA";
        let mut payload = compressed.to_vec();
        payload.extend_from_slice(stored);
        let index_at = HEADER_SIZE;
        let payload_at = index_at + INDEX_ENTRY_SIZE;
        let mut package = vec![0u8; payload_at + payload.len()];
        package[..4].copy_from_slice(&PACKAGE_MAGIC);
        package[4..6].copy_from_slice(&PACKAGE_VERSION.to_le_bytes());
        package[8..12].copy_from_slice(&1u32.to_le_bytes());
        package[12..16].copy_from_slice(&(index_at as u32).to_le_bytes());
        package[index_at..index_at + 8].copy_from_slice(&77u64.to_le_bytes());
        package[index_at + 8..index_at + 16].copy_from_slice(&(payload_at as u64).to_le_bytes());
        package[index_at + 16..index_at + 24].copy_from_slice(&(payload.len() as u64).to_le_bytes());
        package[payload_at..].copy_from_slice(&payload);

        let mut reader = PackageReader::from_reader(Cursor::new(package)).unwrap();
        let budget = MemoryBudget::new(256);
        let mut cache = ChunkCache::with_budget(64, budget.clone());
        let mut workspace = DecompressionWorkspace::try_new(&budget, 32, 64).unwrap();
        let table = ChunkTable::try_new(
            &budget, ResourceId(77), (compressed.len() + stored.len()) as u64, 24,
            &[
                ChunkDescriptor {
                    compressed_offset: 0, compressed_size: compressed.len() as u32,
                    decoded_offset: 0, decoded_size: 20, codec: ResourceCodec::Zlib,
                },
                ChunkDescriptor {
                    compressed_offset: compressed.len() as u64, compressed_size: 4,
                    decoded_offset: 20, decoded_size: 4, codec: ResourceCodec::Stored,
                },
            ],
        ).unwrap();

        let mut output = [0u8; 4];
        let first = read_decoded_range_cached(
            &mut reader, &mut cache, &table, 19, &mut workspace, &mut output,
        ).unwrap();
        assert_eq!(&output, b"!DAT");
        assert_eq!(first, DecodedRangeRead { bytes_read: 4, cache_hits: 0, cache_insertions: 2 });

        output.fill(0);
        let second = read_decoded_range_cached(
            &mut reader, &mut cache, &table, 19, &mut workspace, &mut output,
        ).unwrap();
        assert_eq!(&output, b"!DAT");
        assert_eq!(second, DecodedRangeRead { bytes_read: 4, cache_hits: 2, cache_insertions: 0 });
    }

    #[test]
    fn decoded_range_rejects_out_of_bounds_without_touching_cache() {
        use ixr_resource::chunks::{ChunkDescriptor, ChunkTable, ResourceCodec};

        let mut reader = PackageReader::from_reader(Cursor::new(compressed_fixture())).unwrap();
        let budget = MemoryBudget::new(256);
        let mut cache = ChunkCache::with_budget(64, budget.clone());
        let mut workspace = DecompressionWorkspace::try_new(&budget, 32, 64).unwrap();
        let table = ChunkTable::try_new(
            &budget, ResourceId(55), ZLIB_HELLO.len() as u64, 20,
            &[ChunkDescriptor {
                compressed_offset: 0, compressed_size: ZLIB_HELLO.len() as u32,
                decoded_offset: 0, decoded_size: 20, codec: ResourceCodec::Zlib,
            }],
        ).unwrap();
        let mut output = [0u8; 2];

        assert!(matches!(
            read_decoded_range_cached(&mut reader, &mut cache, &table, 19, &mut workspace, &mut output),
            Err(CachedDecodeError::DecodedRangeOutOfBounds { .. })
        ));
        assert_eq!(cache.entry_count(), 0);
    }

    #[test]
    fn invalid_range_does_not_pollute_cache() {
        let mut reader = PackageReader::from_reader(Cursor::new(fixture())).unwrap();
        let mut cache = ChunkCache::new(16);
        let mut output = [0u8; 4];
        assert_eq!(
            read_cached_range(&mut reader, &mut cache, ResourceId(42), 14, &mut output),
            Err(StreamError::RangeOutOfBounds)
        );
        assert_eq!(cache.entry_count(), 0);
    }
}
