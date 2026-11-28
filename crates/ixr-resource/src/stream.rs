//! File-backed, bounded access to an IXRP v1 package.
//!
//! Unlike ResourceIndex::parse, this reader does not require the package
//! payload to be resident in memory. It reads the small index once, then
//! seeks to caller-requested ranges and fills caller-owned buffers.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use ixr_memory::{MemoryBudget, MemoryReservation, ReserveError};
use super::decompression::{DecodeError, DecompressionWorkspace};
use super::{HEADER_SIZE, INDEX_ENTRY_SIZE, PACKAGE_MAGIC, PACKAGE_VERSION, ResourceEntry, ResourceId};

/// Maximum index allocation accepted by this first streaming implementation.
pub const MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamError {
    Io(io::ErrorKind),
    InvalidHeader,
    UnsupportedVersion(u16),
    IndexOutOfBounds,
    IndexTooLarge { bytes: usize, maximum: usize },
    ArithmeticOverflow,
    PayloadOutOfBounds(ResourceId),
    PayloadOverlapsIndex(ResourceId),
    DuplicateId(ResourceId),
    ResourceNotFound(ResourceId),
    RangeOutOfBounds,
    MemoryBudget(ReserveError),
    AllocationFailed { bytes: usize },
}

impl std::fmt::Display for StreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(kind) => write!(f, "package I/O failed: {kind:?}"),
            Self::InvalidHeader => f.write_str("invalid IXRP header"),
            Self::UnsupportedVersion(version) => write!(f, "unsupported IXRP version {version}"),
            Self::IndexOutOfBounds => f.write_str("IXRP index is outside the package"),
            Self::IndexTooLarge { bytes, maximum } => {
                write!(f, "IXRP index is {bytes} bytes; maximum is {maximum}")
            }
            Self::ArithmeticOverflow => f.write_str("IXRP offset arithmetic overflow"),
            Self::PayloadOutOfBounds(id) => write!(f, "resource {} is outside the package", id.0),
            Self::PayloadOverlapsIndex(id) => {
                write!(f, "resource {} overlaps the IXRP index", id.0)
            }
            Self::DuplicateId(id) => write!(f, "duplicate IXRP resource id {}", id.0),
            Self::ResourceNotFound(id) => write!(f, "IXRP resource {} was not found", id.0),
            Self::RangeOutOfBounds => f.write_str("requested range is outside the resource"),
            Self::MemoryBudget(error) => write!(f, "package index exceeds runtime memory budget: {error}"),
            Self::AllocationFailed { bytes } => write!(f, "could not allocate {bytes} bytes for package index"),
        }
    }
}

impl std::error::Error for StreamError {}

/// Failure while reading and decoding one bounded resource chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamDecodeError<E> {
    Stream(StreamError),
    Decode(DecodeError<E>),
}


fn io_error(error: io::Error) -> StreamError {
    StreamError::Io(error.kind())
}

/// Reads an IXRP package without loading its payload into memory.
///
/// The reader owns the underlying seekable source. The index is bounded to
/// MAX_INDEX_BYTES; resource data is read only into the caller's output slice.
#[derive(Debug)]
pub struct PackageReader<R> {
    reader: R,
    entries: HashMap<ResourceId, ResourceEntry>,
    file_len: u64,
    index_reservation: Option<MemoryReservation>,
}

impl<R: Read + Seek> PackageReader<R> {
    pub fn from_reader(reader: R) -> Result<Self, StreamError> {
        Self::from_reader_inner(reader, None)
    }

    /// Opens a package while charging its retained metadata index to a shared runtime budget.
    /// The reservation conservatively accounts for the raw index plus estimated hash-map storage.
    pub fn from_reader_with_budget(
        reader: R,
        budget: &MemoryBudget,
    ) -> Result<Self, StreamError> {
        Self::from_reader_inner(reader, Some(budget))
    }

    fn from_reader_inner(
        mut reader: R,
        budget: Option<&MemoryBudget>,
    ) -> Result<Self, StreamError> {
        let file_len = reader.seek(SeekFrom::End(0)).map_err(io_error)?;
        if file_len < HEADER_SIZE as u64 {
            return Err(StreamError::InvalidHeader);
        }

        reader.seek(SeekFrom::Start(0)).map_err(io_error)?;
        let mut header = [0u8; HEADER_SIZE];
        reader.read_exact(&mut header).map_err(io_error)?;
        if header[0..4] != PACKAGE_MAGIC {
            return Err(StreamError::InvalidHeader);
        }

        let version = u16::from_le_bytes([header[4], header[5]]);
        if version != PACKAGE_VERSION {
            return Err(StreamError::UnsupportedVersion(version));
        }

        let count = u32::from_le_bytes(header[8..12].try_into().map_err(|_| StreamError::InvalidHeader)?) as usize;
        let index_offset = u32::from_le_bytes(header[12..16].try_into().map_err(|_| StreamError::InvalidHeader)?) as u64;
        let index_bytes = count.checked_mul(INDEX_ENTRY_SIZE).ok_or(StreamError::ArithmeticOverflow)?;
        if index_bytes > MAX_INDEX_BYTES {
            return Err(StreamError::IndexTooLarge { bytes: index_bytes, maximum: MAX_INDEX_BYTES });
        }

        let index_end = index_offset
            .checked_add(index_bytes as u64)
            .ok_or(StreamError::ArithmeticOverflow)?;
        if index_offset < HEADER_SIZE as u64 || index_end > file_len {
            return Err(StreamError::IndexOutOfBounds);
        }

        // Keep accounting conservative while both the raw index bytes and the
        // retained HashMap are live. The per-entry allowance includes the
        // key/value pair plus bucket/control overhead; it is an accounting
        // estimate, not allocator telemetry.
        // HashMap uses spare buckets to preserve its load-factor invariant.
        // Estimate the bucket table rather than multiplying by entry count,
        // which underestimates small maps (their first allocation has a minimum
        // bucket count). One control byte per bucket plus table metadata is
        // included. This is a conservative accounting estimate, not telemetry.
        let bucket_count = if count == 0 {
            0
        } else {
            count
                .checked_add(1)
                .ok_or(StreamError::ArithmeticOverflow)?
                .max(4)
                .checked_next_power_of_two()
                .ok_or(StreamError::ArithmeticOverflow)?
        };
        let bucket_bytes = std::mem::size_of::<(ResourceId, ResourceEntry)>()
            .checked_add(1)
            .ok_or(StreamError::ArithmeticOverflow)?;
        let map_estimate = bucket_count
            .checked_mul(bucket_bytes)
            .and_then(|bytes| bytes.checked_add(std::mem::size_of::<[usize; 2]>()))
            .ok_or(StreamError::ArithmeticOverflow)?;
        let reservation_bytes = index_bytes
            .checked_add(map_estimate)
            .ok_or(StreamError::ArithmeticOverflow)?;
        let mut index_reservation = budget
            .map(|budget| budget.try_reserve(reservation_bytes).map_err(StreamError::MemoryBudget))
            .transpose()?;

        let mut raw_index = Vec::new();
        raw_index
            .try_reserve_exact(index_bytes)
            .map_err(|_| StreamError::AllocationFailed { bytes: index_bytes })?;
        raw_index.resize(index_bytes, 0);
        reader.seek(SeekFrom::Start(index_offset)).map_err(io_error)?;
        reader.read_exact(&mut raw_index).map_err(io_error)?;

        let mut entries = HashMap::new();
        entries
            .try_reserve(count)
            .map_err(|_| StreamError::AllocationFailed { bytes: map_estimate })?;
        for raw in raw_index.chunks_exact(INDEX_ENTRY_SIZE) {
            let id = ResourceId(u64::from_le_bytes(raw[0..8].try_into().map_err(|_| StreamError::InvalidHeader)?));
            let offset = u64::from_le_bytes(raw[8..16].try_into().map_err(|_| StreamError::InvalidHeader)?);
            let size = u64::from_le_bytes(raw[16..24].try_into().map_err(|_| StreamError::InvalidHeader)?);
            let end = offset.checked_add(size).ok_or(StreamError::ArithmeticOverflow)?;

            if offset < HEADER_SIZE as u64 || end > file_len {
                return Err(StreamError::PayloadOutOfBounds(id));
            }
            if size != 0 && offset < index_end && index_offset < end {
                return Err(StreamError::PayloadOverlapsIndex(id));
            }
            if entries.insert(id, ResourceEntry { id, offset, size }).is_some() {
                return Err(StreamError::DuplicateId(id));
            }
        }

        // The raw index buffer is now disposable. Keep only the retained-map
        // estimate charged for the lifetime of this PackageReader; peak_bytes
        // preserves the larger parse-time high-water mark.
        drop(raw_index);
        if let Some(reservation) = index_reservation.as_mut() {
            reservation
                .resize(map_estimate)
                .map_err(StreamError::MemoryBudget)?;
        }

        Ok(Self { reader, entries, file_len, index_reservation })
    }

    pub fn file_len(&self) -> u64 {
        self.file_len
    }

    pub fn resource_count(&self) -> usize {
        self.entries.len()
    }

    /// Bytes currently charged for the retained index estimate.
    /// The shared budget's peak counter also records the larger parse-time estimate.
    /// Returns zero when opened without a shared MemoryBudget.
    pub fn index_reserved_bytes(&self) -> usize {
        self.index_reservation.as_ref().map_or(0, MemoryReservation::bytes)
    }

    pub fn entry(&self, id: ResourceId) -> Result<ResourceEntry, StreamError> {
        self.entries.get(&id).copied().ok_or(StreamError::ResourceNotFound(id))
    }

    /// Reads one encoded resource chunk into a budgeted workspace and decodes it.
    ///
    /// compressed_len describes one independently decodable chunk and must
    /// fit the workspace input buffer. The decoder writes only to the fixed
    /// output slice; this API cannot grow that allocation.
    ///
    /// This is codec-neutral. The caller must supply a decoder for a format
    /// it has independently validated; this does not implement game codecs.
    pub fn read_and_decode<'w, E>(
        &mut self,
        id: ResourceId,
        relative_offset: u64,
        compressed_len: usize,
        workspace: &'w mut DecompressionWorkspace,
        decoder: impl FnOnce(&[u8], &mut [u8]) -> Result<usize, E>,
    ) -> Result<&'w [u8], StreamDecodeError<E>> {
        let input_capacity = workspace.input_capacity();
        if compressed_len > input_capacity {
            return Err(StreamDecodeError::Decode(DecodeError::InputTooLarge {
                supplied_bytes: compressed_len,
                input_capacity,
            }));
        }

        self.read_range(
            id,
            relative_offset,
            &mut workspace.input_buffer_mut()[..compressed_len],
        )
        .map_err(StreamDecodeError::Stream)?;

        workspace
            .decode(compressed_len, decoder)
            .map_err(StreamDecodeError::Decode)
    }

    /// Reads exactly output.len() bytes from a resource-relative range.
    ///
    /// The caller controls peak payload memory by choosing the output slice
    /// size. An empty slice is a valid zero-byte read at any in-range offset.
    pub fn read_range(
        &mut self,
        id: ResourceId,
        relative_offset: u64,
        output: &mut [u8],
    ) -> Result<usize, StreamError> {
        let entry = self.entry(id)?;
        let relative_end = relative_offset
            .checked_add(output.len() as u64)
            .ok_or(StreamError::ArithmeticOverflow)?;
        if relative_end > entry.size {
            return Err(StreamError::RangeOutOfBounds);
        }

        let absolute_start = entry.offset
            .checked_add(relative_offset)
            .ok_or(StreamError::ArithmeticOverflow)?;
        let absolute_end = absolute_start
            .checked_add(output.len() as u64)
            .ok_or(StreamError::ArithmeticOverflow)?;
        if absolute_end > self.file_len {
            return Err(StreamError::PayloadOutOfBounds(id));
        }

        self.reader.seek(SeekFrom::Start(absolute_start)).map_err(io_error)?;
        self.reader.read_exact(output).map_err(io_error)?;
        Ok(output.len())
    }

    /// Reads a bounded range with an optional runtime-budgeted cache.
    /// Cache entries are keyed by resource and offset; a cached entry is used
    /// only when its length exactly matches the requested range. Cache failure
    /// never fails the underlying file read.
    pub fn read_range_cached(
        &mut self,
        cache: &mut super::ChunkCache,
        id: ResourceId,
        relative_offset: u64,
        output: &mut [u8],
    ) -> Result<usize, StreamError> {
        if let Some(cached) = cache.get(id, relative_offset) {
            if cached.len() == output.len() {
                output.copy_from_slice(cached);
                return Ok(output.len());
            }
        }

        let read = self.read_range(id, relative_offset, output)?;
        let _ = cache.insert_copy(id, relative_offset, output);
        Ok(read)
    }
}

impl PackageReader<File> {
    /// Opens a package file. Only its bounded index is allocated at open time.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StreamError> {
        let file = File::open(path).map_err(io_error)?;
        Self::from_reader(file)
    }

    /// Opens a package and charges its index representation to a shared budget.
    pub fn open_with_budget(
        path: impl AsRef<Path>,
        budget: &MemoryBudget,
    ) -> Result<Self, StreamError> {
        let file = File::open(path).map_err(io_error)?;
        Self::from_reader_with_budget(file, budget)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn package(resources: &[(u64, &[u8])]) -> Vec<u8> {
        let index_offset = HEADER_SIZE;
        let payload_offset = index_offset + resources.len() * INDEX_ENTRY_SIZE;
        let payload_len: usize = resources.iter().map(|(_, bytes)| bytes.len()).sum();
        let mut out = vec![0u8; payload_offset + payload_len];
        out[0..4].copy_from_slice(&PACKAGE_MAGIC);
        out[4..6].copy_from_slice(&PACKAGE_VERSION.to_le_bytes());
        out[8..12].copy_from_slice(&(resources.len() as u32).to_le_bytes());
        out[12..16].copy_from_slice(&(index_offset as u32).to_le_bytes());

        let mut payload_at = payload_offset;
        for (index, (id, bytes)) in resources.iter().enumerate() {
            let at = index_offset + index * INDEX_ENTRY_SIZE;
            out[at..at + 8].copy_from_slice(&id.to_le_bytes());
            out[at + 8..at + 16].copy_from_slice(&(payload_at as u64).to_le_bytes());
            out[at + 16..at + 24].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
            out[payload_at..payload_at + bytes.len()].copy_from_slice(bytes);
            payload_at += bytes.len();
        }
        out
    }

    #[test]
    fn reads_small_ranges_without_a_whole_resource_buffer() {
        let bytes = package(&[(7, b"abcdefgh")]);
        let mut reader = PackageReader::from_reader(Cursor::new(bytes)).unwrap();
        let mut output = [0u8; 3];
        assert_eq!(reader.read_range(ResourceId(7), 2, &mut output).unwrap(), 3);
        assert_eq!(&output, b"cde");
        assert_eq!(reader.resource_count(), 1);
    }

    #[test]
    fn cached_range_reads_reuse_payload_and_obey_budget() {
        use ixr_memory::MemoryBudget;

        let bytes = package(&[(7, b"abcdefgh")]);
        let mut reader = PackageReader::from_reader(Cursor::new(bytes)).unwrap();
        let budget = MemoryBudget::new(8);
        let mut cache = super::super::ChunkCache::with_budget(8, budget.clone());
        let mut output = [0u8; 4];

        assert_eq!(reader.read_range_cached(&mut cache, ResourceId(7), 2, &mut output).unwrap(), 4);
        assert_eq!(&output, b"cdef");
        assert_eq!(cache.entry_count(), 1);
        assert_eq!(cache.used_bytes(), 4);
        assert_eq!(budget.used_bytes(), 4);

        output.fill(0);
        assert_eq!(reader.read_range_cached(&mut cache, ResourceId(7), 2, &mut output).unwrap(), 4);
        assert_eq!(&output, b"cdef");
        assert_eq!(cache.entry_count(), 1);
        assert_eq!(budget.used_bytes(), 4);
    }

    #[test]
    fn rejects_ranges_outside_the_resource() {
        let bytes = package(&[(7, b"abcdefgh")]);
        let mut reader = PackageReader::from_reader(Cursor::new(bytes)).unwrap();
        let mut output = [0u8; 2];
        assert_eq!(reader.read_range(ResourceId(7), 7, &mut output), Err(StreamError::RangeOutOfBounds));
    }

    #[test]
    fn rejects_duplicate_resource_ids() {
        let bytes = package(&[(7, b"a"), (7, b"b")]);
        assert_eq!(PackageReader::from_reader(Cursor::new(bytes)).unwrap_err(), StreamError::DuplicateId(ResourceId(7)));
    }

    #[test]
    fn rejects_payload_that_overlaps_the_index() {
        let mut bytes = package(&[(7, b"abc")]);
        let index = HEADER_SIZE;
        bytes[index + 8..index + 16].copy_from_slice(&(HEADER_SIZE as u64).to_le_bytes());
        assert_eq!(PackageReader::from_reader(Cursor::new(bytes)).unwrap_err(), StreamError::PayloadOverlapsIndex(ResourceId(7)));
    }

    #[test]
    fn rejects_truncated_index() {
        let mut bytes = vec![0u8; HEADER_SIZE];
        bytes[0..4].copy_from_slice(&PACKAGE_MAGIC);
        bytes[4..6].copy_from_slice(&PACKAGE_VERSION.to_le_bytes());
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        assert_eq!(PackageReader::from_reader(Cursor::new(bytes)).unwrap_err(), StreamError::IndexOutOfBounds);
    }

    #[test]
    fn rejects_payload_outside_the_file() {
        let mut bytes = package(&[(7, b"a")]);
        let index = HEADER_SIZE;
        bytes[index + 8..index + 16].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(PackageReader::from_reader(Cursor::new(bytes)).unwrap_err(), StreamError::ArithmeticOverflow);
    }

    #[test]
    fn rejects_an_index_above_the_memory_cap_before_allocating_it() {
        let mut bytes = vec![0u8; HEADER_SIZE];
        bytes[0..4].copy_from_slice(&PACKAGE_MAGIC);
        bytes[4..6].copy_from_slice(&PACKAGE_VERSION.to_le_bytes());
        let count = (MAX_INDEX_BYTES / INDEX_ENTRY_SIZE + 1) as u32;
        bytes[8..12].copy_from_slice(&count.to_le_bytes());
        bytes[12..16].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        assert!(matches!(
            PackageReader::from_reader(Cursor::new(bytes)),
            Err(StreamError::IndexTooLarge { .. })
        ));
    }

    #[test]
    fn reads_and_decodes_a_bounded_chunk_through_the_public_pipeline() {
        use crate::decompression::DecompressionWorkspace;
        use ixr_memory::MemoryBudget;

        // Test-only RLE fixture; this is not a production game codec.
        let encoded = [3u8, b'A', 2, b'B'];
        let bytes = package(&[(91, &encoded)]);
        let mut reader = PackageReader::from_reader(Cursor::new(bytes)).unwrap();
        let budget = MemoryBudget::new(32);
        let mut workspace = DecompressionWorkspace::try_new(&budget, 8, 8).unwrap();

        let decoded = reader
            .read_and_decode(ResourceId(91), 0, encoded.len(), &mut workspace, |input, output| {
                if input.len() % 2 != 0 {
                    return Err("malformed RLE fixture");
                }
                let mut written = 0usize;
                for pair in input.chunks_exact(2) {
                    let end = written.checked_add(pair[0] as usize).ok_or("length overflow")?;
                    let target = output.get_mut(written..end).ok_or("output capacity exceeded")?;
                    target.fill(pair[1]);
                    written = end;
                }
                Ok(written)
            })
            .unwrap();

        assert_eq!(decoded, b"AAABB");
        assert_eq!(budget.used_bytes(), 16);
        drop(workspace);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn pipeline_rejects_encoded_chunks_larger_than_workspace_before_io_or_decode() {
        use crate::decompression::DecompressionWorkspace;
        use ixr_memory::MemoryBudget;

        let bytes = package(&[(91, b"abcd")]);
        let mut reader = PackageReader::from_reader(Cursor::new(bytes)).unwrap();
        let budget = MemoryBudget::new(8);
        let mut workspace = DecompressionWorkspace::try_new(&budget, 2, 6).unwrap();
        let mut called = false;

        let result = reader.read_and_decode(ResourceId(91), 0, 3, &mut workspace, |_, _| {
            called = true;
            Ok::<usize, ()>(0)
        });

        assert_eq!(
            result,
            Err(StreamDecodeError::Decode(DecodeError::InputTooLarge {
                supplied_bytes: 3,
                input_capacity: 2,
            }))
        );
        assert!(!called);
        assert_eq!(budget.used_bytes(), 8);
    }

    #[test]
    fn pipeline_propagates_file_range_errors_without_calling_the_decoder() {
        use crate::decompression::DecompressionWorkspace;
        use ixr_memory::MemoryBudget;

        let bytes = package(&[(91, b"abcd")]);
        let mut reader = PackageReader::from_reader(Cursor::new(bytes)).unwrap();
        let budget = MemoryBudget::new(8);
        let mut workspace = DecompressionWorkspace::try_new(&budget, 4, 4).unwrap();
        let mut called = false;

        let result = reader.read_and_decode(ResourceId(91), 3, 2, &mut workspace, |_, _| {
            called = true;
            Ok::<usize, ()>(0)
        });

        assert_eq!(result, Err(StreamDecodeError::Stream(StreamError::RangeOutOfBounds)));
        assert!(!called);
        assert_eq!(budget.used_bytes(), 8);
    }

    #[test]
    fn pipeline_propagates_decoder_errors_without_releasing_live_workspace() {
        use crate::decompression::DecompressionWorkspace;
        use ixr_memory::MemoryBudget;

        let bytes = package(&[(91, b"bad!")]);
        let mut reader = PackageReader::from_reader(Cursor::new(bytes)).unwrap();
        let budget = MemoryBudget::new(8);
        let mut workspace = DecompressionWorkspace::try_new(&budget, 4, 4).unwrap();

        let result = reader.read_and_decode(ResourceId(91), 0, 4, &mut workspace, |_, _| {
            Err::<usize, _>("corrupt encoded chunk")
        });

        assert_eq!(
            result,
            Err(StreamDecodeError::Decode(DecodeError::Codec("corrupt encoded chunk")))
        );
        assert_eq!(budget.used_bytes(), 8);
    }

    #[test]
    fn shared_budget_accounts_for_package_index_until_reader_is_dropped() {
        use ixr_memory::MemoryBudget;

        let bytes = package(&[(7, b"abcdefgh")]);
        let budget = MemoryBudget::new(1024);
        let reader = PackageReader::from_reader_with_budget(Cursor::new(bytes), &budget).unwrap();

        let bucket_bytes = std::mem::size_of::<(ResourceId, ResourceEntry)>() + 1;
        let retained_estimate = 4 * bucket_bytes + std::mem::size_of::<[usize; 2]>();
        assert_eq!(reader.index_reserved_bytes(), retained_estimate);
        assert_eq!(budget.used_bytes(), retained_estimate);
        assert_eq!(budget.peak_bytes(), retained_estimate + 24);
        drop(reader);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn failed_package_validation_releases_temporary_index_reservation() {
        use ixr_memory::MemoryBudget;

        let mut bytes = package(&[(7, b"abcdefgh")]);
        bytes[HEADER_SIZE + 8..HEADER_SIZE + 16].copy_from_slice(&u64::MAX.to_le_bytes());
        let budget = MemoryBudget::new(1024);

        assert_eq!(
            PackageReader::from_reader_with_budget(Cursor::new(bytes), &budget).unwrap_err(),
            StreamError::ArithmeticOverflow
        );
        assert_eq!(budget.used_bytes(), 0);
        assert!(budget.peak_bytes() > 0);
    }

    #[test]
    fn package_index_budget_is_reserved_before_index_allocations() {
        use ixr_memory::MemoryBudget;

        let bytes = package(&[(7, b"abcdefgh")]);
        let budget = MemoryBudget::new(71);
        let result = PackageReader::from_reader_with_budget(Cursor::new(bytes), &budget);

        assert!(matches!(result, Err(StreamError::MemoryBudget(_))));
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn rejects_unknown_resource() {
        let bytes = package(&[(7, b"a")]);
        let reader = PackageReader::from_reader(Cursor::new(bytes)).unwrap();
        assert_eq!(reader.entry(ResourceId(8)), Err(StreamError::ResourceNotFound(ResourceId(8))));
    }
}
