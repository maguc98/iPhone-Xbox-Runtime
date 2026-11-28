//! Loader validation and bounded resource-streaming integration.

use ixr_resource::{stream::{PackageReader, StreamError}, ChunkCache, ResourceId};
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

/// Reads a bounded range into caller-owned memory, using the shared ChunkCache.
///
/// The caller controls allocation and peak output memory through `output`.
/// On a cache miss, the package is read directly into that buffer. The cache
/// stores a copy and accounts for it against the runtime MemoryBudget. Cache
/// pressure is non-fatal: the requested read succeeds even when the chunk
/// cannot be retained. Cache keys are resource ID + relative offset; callers
/// should use stable chunk boundaries/sizes when they want repeatable hits.
pub fn read_cached_range<R: Read + Seek>(
    reader: &mut PackageReader<R>,
    cache: &mut ChunkCache,
    id: ResourceId,
    relative_offset: u64,
    output: &mut [u8],
) -> Result<CachedRead, StreamError> {
    if let Some(cached) = cache.get(id, relative_offset) {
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
    let cache_inserted = cache.insert(id, relative_offset, output.to_vec());
    Ok(CachedRead {
        bytes_read,
        cache_hit: false,
        cache_inserted,
    })
}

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
    fn cache_pressure_does_not_fail_streaming_read() {
        let mut reader = PackageReader::from_reader(Cursor::new(fixture())).unwrap();
        let mut cache = ChunkCache::new(2);
        let mut output = [0u8; 4];
        let result = read_cached_range(&mut reader, &mut cache, ResourceId(42), 0, &mut output).unwrap();
        assert_eq!(output, *b"0123");
        assert_eq!(result, CachedRead { bytes_read: 4, cache_hit: false, cache_inserted: false });
        assert_eq!(cache.used_bytes(), 0);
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
