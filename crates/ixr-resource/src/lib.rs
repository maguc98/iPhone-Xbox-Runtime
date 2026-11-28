//! Resource package primitives for IXR.
//!
//! Prototype v1: uncompressed byte ranges. Package layout:
//! 16-byte header: magic "IXRP", version u16 LE, reserved u16, count u32, index offset u32.
//! 24-byte index entries: resource id u64, offset u64, length u64.
//! Payload bytes are stored at indexed offsets. Reads are caller-buffer bounded.

use core::fmt;
use std::collections::HashMap;

pub const PACKAGE_MAGIC: [u8; 4] = *b"IXRP";
pub const PACKAGE_VERSION: u16 = 1;
pub const HEADER_SIZE: usize = 16;
pub const INDEX_ENTRY_SIZE: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResourceId(pub u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceEntry { pub id: ResourceId, pub offset: u64, pub size: u64 }
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceError { InvalidHeader, UnsupportedVersion(u16), IndexOutOfBounds, DuplicateId(ResourceId), ResourceNotFound(ResourceId), RangeOutOfBounds, ArithmeticOverflow }
impl fmt::Display for ResourceError { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{self:?}") } }
impl std::error::Error for ResourceError {}

#[derive(Debug, Clone)]
pub struct ResourceIndex { entries: HashMap<ResourceId, ResourceEntry> }
impl ResourceIndex {
    pub fn parse(package: &[u8]) -> Result<Self, ResourceError> {
        if package.len() < HEADER_SIZE || package[..4] != PACKAGE_MAGIC { return Err(ResourceError::InvalidHeader); }
        let version = u16::from_le_bytes([package[4], package[5]]);
        if version != PACKAGE_VERSION { return Err(ResourceError::UnsupportedVersion(version)); }
        let count = u32::from_le_bytes(package[8..12].try_into().map_err(|_| ResourceError::InvalidHeader)?) as usize;
        let index_offset = u32::from_le_bytes(package[12..16].try_into().map_err(|_| ResourceError::InvalidHeader)?) as usize;
        let index_bytes = count.checked_mul(INDEX_ENTRY_SIZE).ok_or(ResourceError::ArithmeticOverflow)?;
        let index_end = index_offset.checked_add(index_bytes).ok_or(ResourceError::ArithmeticOverflow)?;
        if index_offset < HEADER_SIZE || index_end > package.len() { return Err(ResourceError::IndexOutOfBounds); }
        let mut entries = HashMap::with_capacity(count);
        for i in 0..count {
            let s = index_offset + i * INDEX_ENTRY_SIZE;
            let id = ResourceId(u64::from_le_bytes(package[s..s+8].try_into().map_err(|_| ResourceError::InvalidHeader)?));
            let offset = u64::from_le_bytes(package[s+8..s+16].try_into().map_err(|_| ResourceError::InvalidHeader)?);
            let size = u64::from_le_bytes(package[s+16..s+24].try_into().map_err(|_| ResourceError::InvalidHeader)?);
            if offset.checked_add(size).ok_or(ResourceError::ArithmeticOverflow)? > package.len() as u64 { return Err(ResourceError::IndexOutOfBounds); }
            if entries.insert(id, ResourceEntry { id, offset, size }).is_some() { return Err(ResourceError::DuplicateId(id)); }
        }
        Ok(Self { entries })
    }
    pub fn get(&self, id: ResourceId) -> Result<ResourceEntry, ResourceError> { self.entries.get(&id).copied().ok_or(ResourceError::ResourceNotFound(id)) }
    pub fn len(&self) -> usize { self.entries.len() }
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }
}

/// Copy a bounded resource range into caller-owned memory without whole-resource allocation.
pub fn read_range(package: &[u8], entry: ResourceEntry, relative_offset: u64, output: &mut [u8]) -> Result<usize, ResourceError> {
    let end = relative_offset.checked_add(output.len() as u64).ok_or(ResourceError::ArithmeticOverflow)?;
    if end > entry.size { return Err(ResourceError::RangeOutOfBounds); }
    let start = entry.offset.checked_add(relative_offset).ok_or(ResourceError::ArithmeticOverflow)?;
    let absolute_end = start.checked_add(output.len() as u64).ok_or(ResourceError::ArithmeticOverflow)?;
    if absolute_end > package.len() as u64 { return Err(ResourceError::IndexOutOfBounds); }
    output.copy_from_slice(&package[start as usize..absolute_end as usize]);
    Ok(output.len())
}

#[derive(Debug)]
pub struct ChunkCache {
    capacity_bytes: usize,
    used_bytes: usize,
    clock: u64,
    entries: HashMap<(u64, ResourceId, u64), CacheEntry>,
    budget: ixr_memory::MemoryBudget,
}

#[derive(Debug)]
struct CacheEntry {
    bytes: Vec<u8>,
    touched: u64,
    reservation: ixr_memory::MemoryReservation,
}

impl ChunkCache {
    /// Creates a cache with a private budget equal to its local capacity.
    pub fn new(capacity_bytes: usize) -> Self {
        Self::with_budget(capacity_bytes, ixr_memory::MemoryBudget::new(capacity_bytes))
    }

    /// Creates a cache whose payload bytes count against a runtime-wide budget.
    ///
    /// Cloning the same MemoryBudget into other subsystems makes their live
    /// reservations compete atomically for one shared limit.
    pub fn with_budget(capacity_bytes: usize, budget: ixr_memory::MemoryBudget) -> Self {
        Self {
            capacity_bytes,
            used_bytes: 0,
            clock: 0,
            entries: HashMap::new(),
            budget,
        }
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn capacity_bytes(&self) -> usize {
        self.capacity_bytes
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Looks up a chunk in the default namespace (0).
    pub fn get(&mut self, id: ResourceId, offset: u64) -> Option<&[u8]> {
        self.get_scoped(0, id, offset)
    }

    /// Looks up a chunk using a caller-supplied package/cache namespace.
    /// Namespaces prevent different packages with the same resource ID and
    /// offset from accidentally sharing decoded bytes.
    pub fn get_scoped(&mut self, namespace: u64, id: ResourceId, offset: u64) -> Option<&[u8]> {
        self.clock = self.clock.wrapping_add(1);
        let now = self.clock;
        self.entries
            .get_mut(&(namespace, id, offset))
            .map(|entry| {
                entry.touched = now;
                entry.bytes.as_slice()
            })
    }

    /// Inserts a chunk if both local capacity and the shared runtime budget allow it.
    ///
    /// Least-recently-used entries in this cache are evicted to make room. If
    /// another subsystem owns the remaining budget and no local entry can be
    /// evicted, insertion fails without exceeding the shared limit.
    pub fn insert(&mut self, id: ResourceId, offset: u64, bytes: Vec<u8>) -> bool {
        self.insert_scoped(0, id, offset, bytes)
    }

    /// Inserts a chunk in the supplied namespace while respecting local and shared budgets.
    pub fn insert_scoped(&mut self, namespace: u64, id: ResourceId, offset: u64, bytes: Vec<u8>) -> bool {
        let new_size = bytes.len();
        if new_size > self.capacity_bytes {
            return false;
        }

        self.clock = self.clock.wrapping_add(1);
        let now = self.clock;
        let key = (namespace, id, offset);

        if let Some(mut existing) = self.entries.remove(&key) {
            let old_size = existing.bytes.len();

            if new_size <= old_size {
                // Shrinking cannot fail and returns the difference immediately.
                let _ = existing.reservation.resize(new_size);
                self.used_bytes -= old_size - new_size;
                existing.bytes = bytes;
                existing.touched = now;
                self.entries.insert(key, existing);
                return true;
            }

            // Keep the old value reserved until the replacement can be
            // committed. The old entry is restored if the shared budget
            // cannot grow even after every other local cache entry is evicted.
            while self
                .used_bytes
                .saturating_sub(old_size)
                .checked_add(new_size)
                .is_none_or(|total| total > self.capacity_bytes)
            {
                if !self.evict_lru() {
                    self.entries.insert(key, existing);
                    return false;
                }
            }

            loop {
                if existing.reservation.resize(new_size).is_ok() {
                    break;
                }
                if !self.evict_lru() {
                    self.entries.insert(key, existing);
                    return false;
                }
            }

            self.used_bytes = self.used_bytes - old_size + new_size;
            existing.bytes = bytes;
            existing.touched = now;
            self.entries.insert(key, existing);
            return true;
        }

        while self
            .used_bytes
            .checked_add(new_size)
            .is_none_or(|total| total > self.capacity_bytes)
        {
            if !self.evict_lru() {
                return false;
            }
        }

        let reservation = loop {
            match self.budget.try_reserve(new_size) {
                Ok(reservation) => break reservation,
                Err(_) => {
                    if !self.evict_lru() {
                        return false;
                    }
                }
            }
        };

        self.used_bytes += new_size;
        self.entries.insert(
            key,
            CacheEntry {
                bytes,
                touched: now,
                reservation,
            },
        );
        true
    }

    /// Inserts a copy of a slice while reserving shared budget before allocating.
    ///
    /// This is intended for streaming callers that already own a caller-sized
    /// output buffer. It avoids creating an unbudgeted temporary Vec before
    /// cache accounting begins. A failed insertion may evict the prior entry
    /// with the same key, but never exceeds local or shared cache limits.
    pub fn insert_copy(&mut self, id: ResourceId, offset: u64, source: &[u8]) -> bool {
        self.insert_copy_scoped(0, id, offset, source)
    }

    /// Inserts a copied chunk in a package/cache namespace, reserving budget before allocation.
    pub fn insert_copy_scoped(&mut self, namespace: u64, id: ResourceId, offset: u64, source: &[u8]) -> bool {
        let size = source.len();
        if size > self.capacity_bytes {
            return false;
        }

        let key = (namespace, id, offset);
        if let Some(old) = self.entries.remove(&key) {
            self.used_bytes = self.used_bytes.saturating_sub(old.bytes.len());
            drop(old);
        }

        while self.used_bytes.checked_add(size).is_none_or(|total| total > self.capacity_bytes) {
            if !self.evict_lru() {
                return false;
            }
        }

        let reservation = loop {
            match self.budget.try_reserve(size) {
                Ok(reservation) => break reservation,
                Err(_) => {
                    if !self.evict_lru() {
                        return false;
                    }
                }
            }
        };

        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(size).is_err() {
            drop(reservation);
            return false;
        }
        bytes.extend_from_slice(source);

        self.clock = self.clock.wrapping_add(1);
        let touched = self.clock;
        self.used_bytes += size;
        self.entries.insert(key, CacheEntry { bytes, touched, reservation });
        true
    }

    /// Evicts least-recently-used entries until at most target_bytes remain.
    /// Returns the number of payload bytes released to the shared budget.
    pub fn evict_to(&mut self, target_bytes: usize) -> usize {
        let before = self.used_bytes;
        while self.used_bytes > target_bytes && self.evict_lru() {}
        before - self.used_bytes
    }

    /// Drops every cached chunk and releases all of this cache's reservations.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.used_bytes = 0;
    }

    fn evict_lru(&mut self) -> bool {
        let Some(victim) = self
            .entries
            .iter()
            .min_by_key(|(_, entry)| entry.touched)
            .map(|(key, _)| *key)
        else {
            return false;
        };

        if let Some(entry) = self.entries.remove(&victim) {
            self.used_bytes -= entry.bytes.len();
            // Dropping CacheEntry also drops its MemoryReservation.
            drop(entry);
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ixr_memory::MemoryBudget;

    fn package() -> Vec<u8> {
        let data = b"abcdefgh";
        let index = HEADER_SIZE;
        let payload = HEADER_SIZE + INDEX_ENTRY_SIZE;
        let mut bytes = vec![0; payload + data.len()];
        bytes[..4].copy_from_slice(&PACKAGE_MAGIC);
        bytes[4..6].copy_from_slice(&PACKAGE_VERSION.to_le_bytes());
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&(index as u32).to_le_bytes());
        bytes[16..24].copy_from_slice(&7u64.to_le_bytes());
        bytes[24..32].copy_from_slice(&(payload as u64).to_le_bytes());
        bytes[32..40].copy_from_slice(&(data.len() as u64).to_le_bytes());
        bytes[payload..].copy_from_slice(data);
        bytes
    }

    #[test]
    fn parses_and_reads_range() {
        let bytes = package();
        let entry = ResourceIndex::parse(&bytes).unwrap().get(ResourceId(7)).unwrap();
        let mut output = [0; 3];
        assert_eq!(read_range(&bytes, entry, 2, &mut output).unwrap(), 3);
        assert_eq!(&output, b"cde");
    }

    #[test]
    fn rejects_invalid_header_and_range() {
        let mut bytes = package();
        bytes[0] = 0;
        assert_eq!(ResourceIndex::parse(&bytes).unwrap_err(), ResourceError::InvalidHeader);

        let bytes = package();
        let entry = ResourceIndex::parse(&bytes).unwrap().get(ResourceId(7)).unwrap();
        let mut output = [0; 2];
        assert_eq!(
            read_range(&bytes, entry, 7, &mut output),
            Err(ResourceError::RangeOutOfBounds)
        );
    }

    #[test]
    fn lru_cache_evicts_and_bounds_memory() {
        let budget = MemoryBudget::new(6);
        let mut cache = ChunkCache::with_budget(6, budget.clone());
        assert!(cache.insert(ResourceId(1), 0, b"abc".to_vec()));
        assert!(cache.insert(ResourceId(2), 0, b"def".to_vec()));
        assert_eq!(cache.get(ResourceId(1), 0), Some(&b"abc"[..]));
        assert!(cache.insert(ResourceId(3), 0, b"ghi".to_vec()));
        assert_eq!(cache.get(ResourceId(2), 0), None);
        assert_eq!(cache.used_bytes(), 6);
        assert_eq!(budget.used_bytes(), 6);
        assert!(!cache.insert(ResourceId(4), 0, b"1234567".to_vec()));
    }

    #[test]
    fn scoped_cache_entries_do_not_cross_contaminate_packages() {
        let mut cache = ChunkCache::new(32);
        assert!(cache.insert_copy_scoped(10, ResourceId(7), 0, b"package-A"));
        assert!(cache.insert_copy_scoped(20, ResourceId(7), 0, b"package-B"));
        assert_eq!(cache.get_scoped(10, ResourceId(7), 0), Some(&b"package-A"[..]));
        assert_eq!(cache.get_scoped(20, ResourceId(7), 0), Some(&b"package-B"[..]));
        assert_eq!(cache.get_scoped(30, ResourceId(7), 0), None);
        assert_eq!(cache.entry_count(), 2);
    }

    #[test]
    fn cache_reservations_compete_with_other_runtime_subsystems() {
        let budget = MemoryBudget::new(10);
        let external = budget.try_reserve(7).unwrap();
        let mut cache = ChunkCache::with_budget(10, budget.clone());

        assert!(!cache.insert(ResourceId(1), 0, b"four".to_vec()));
        assert_eq!(cache.used_bytes(), 0);
        assert_eq!(budget.used_bytes(), 7);

        drop(external);
        assert!(cache.insert(ResourceId(1), 0, b"four".to_vec()));
        assert_eq!(budget.used_bytes(), 4);
    }

    #[test]
    fn eviction_and_clear_release_shared_budget() {
        let budget = MemoryBudget::new(8);
        let mut cache = ChunkCache::with_budget(8, budget.clone());

        assert!(cache.insert(ResourceId(1), 0, b"1234".to_vec()));
        assert!(cache.insert(ResourceId(2), 0, b"5678".to_vec()));
        assert_eq!(budget.used_bytes(), 8);

        assert!(cache.insert(ResourceId(3), 0, b"abcd".to_vec()));
        assert_eq!(budget.used_bytes(), 8);
        assert_eq!(cache.evict_to(4), 4);
        assert_eq!(cache.used_bytes(), 4);
        assert_eq!(budget.used_bytes(), 4);

        cache.clear();
        assert_eq!(cache.entry_count(), 0);
        assert_eq!(cache.used_bytes(), 0);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn failed_replacement_preserves_the_existing_chunk() {
        let budget = MemoryBudget::new(8);
        let mut cache = ChunkCache::with_budget(8, budget.clone());
        assert!(cache.insert(ResourceId(1), 0, b"old!".to_vec()));
        let external = budget.try_reserve(3).unwrap();

        assert!(!cache.insert(ResourceId(1), 0, b"newval!!".to_vec()));
        assert_eq!(cache.get(ResourceId(1), 0), Some(&b"old!"[..]));
        assert_eq!(budget.used_bytes(), 7);

        drop(external);
        assert!(cache.insert(ResourceId(1), 0, b"newval!!".to_vec()));
        assert_eq!(cache.get(ResourceId(1), 0), Some(&b"newval!!"[..]));
        assert_eq!(budget.used_bytes(), 8);
    }

    #[test]
    fn replacing_a_chunk_shrinks_its_reservation() {
        let budget = MemoryBudget::new(16);
        let mut cache = ChunkCache::with_budget(16, budget.clone());
        assert!(cache.insert(ResourceId(1), 0, b"12345678".to_vec()));
        assert_eq!(budget.used_bytes(), 8);

        assert!(cache.insert(ResourceId(1), 0, b"abc".to_vec()));
        assert_eq!(cache.used_bytes(), 3);
        assert_eq!(budget.used_bytes(), 3);
    }
}


/// Seekable, file-backed package reads with bounded caller-owned buffers.
pub mod stream;

/// Budgeted input/output scratch buffers for bounded decompression.
pub mod decompression;

/// Bounded standards-based codecs.
pub mod codec;

/// Validated, budgeted tables for compressed resource chunks.
pub mod chunks;

/// Host-side bounded chunk packer that keeps incompressible chunks stored.
pub mod packer;

/// Multi-resource IXRP v2 package writer and file-backed selective reader.
pub mod package_v2;

#[cfg(test)]
mod budget_first_copy_tests {
    use super::*;
    use ixr_memory::MemoryBudget;

    #[test]
    fn copy_insert_reserves_budget_and_stores_slice() {
        let budget = MemoryBudget::new(8);
        let mut cache = ChunkCache::with_budget(8, budget.clone());
        assert!(cache.insert_copy(ResourceId(1), 12, b"chunk"));
        assert_eq!(budget.used_bytes(), 5);
        assert_eq!(cache.get(ResourceId(1), 12), Some(&b"chunk"[..]));
    }

    #[test]
    fn copy_insert_refuses_shared_budget_without_cache_growth() {
        let budget = MemoryBudget::new(8);
        let external = budget.try_reserve(6).unwrap();
        let mut cache = ChunkCache::with_budget(8, budget.clone());
        assert!(!cache.insert_copy(ResourceId(1), 0, b"chunk"));
        assert_eq!(cache.used_bytes(), 0);
        assert_eq!(budget.used_bytes(), 6);
        drop(external);
        assert!(cache.insert_copy(ResourceId(1), 0, b"chunk"));
        assert_eq!(budget.used_bytes(), 5);
    }
}
