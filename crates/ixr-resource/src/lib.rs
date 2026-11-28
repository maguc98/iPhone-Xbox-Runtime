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
pub struct ChunkCache { capacity_bytes: usize, used_bytes: usize, clock: u64, entries: HashMap<(ResourceId, u64), CacheEntry> }
#[derive(Debug)]
struct CacheEntry { bytes: Vec<u8>, touched: u64 }
impl ChunkCache {
    pub fn new(capacity_bytes: usize) -> Self { Self { capacity_bytes, used_bytes: 0, clock: 0, entries: HashMap::new() } }
    pub fn used_bytes(&self) -> usize { self.used_bytes }
    pub fn capacity_bytes(&self) -> usize { self.capacity_bytes }
    pub fn get(&mut self, id: ResourceId, offset: u64) -> Option<&[u8]> {
        self.clock = self.clock.wrapping_add(1); let now = self.clock;
        self.entries.get_mut(&(id, offset)).map(|e| { e.touched = now; e.bytes.as_slice() })
    }
    pub fn insert(&mut self, id: ResourceId, offset: u64, bytes: Vec<u8>) -> bool {
        if bytes.len() > self.capacity_bytes { return false; }
        let key = (id, offset);
        if let Some(old) = self.entries.remove(&key) { self.used_bytes -= old.bytes.len(); }
        while self.used_bytes + bytes.len() > self.capacity_bytes {
            let Some(victim) = self.entries.iter().min_by_key(|(_, e)| e.touched).map(|(k, _)| *k) else { break; };
            if let Some(old) = self.entries.remove(&victim) { self.used_bytes -= old.bytes.len(); }
        }
        self.clock = self.clock.wrapping_add(1); self.used_bytes += bytes.len();
        self.entries.insert(key, CacheEntry { bytes, touched: self.clock }); true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn package() -> Vec<u8> {
        let data = b"abcdefgh"; let idx = HEADER_SIZE; let payload = HEADER_SIZE + INDEX_ENTRY_SIZE;
        let mut p = vec![0; payload + data.len()]; p[..4].copy_from_slice(&PACKAGE_MAGIC);
        p[4..6].copy_from_slice(&PACKAGE_VERSION.to_le_bytes()); p[8..12].copy_from_slice(&1u32.to_le_bytes());
        p[12..16].copy_from_slice(&(idx as u32).to_le_bytes()); p[16..24].copy_from_slice(&7u64.to_le_bytes());
        p[24..32].copy_from_slice(&(payload as u64).to_le_bytes()); p[32..40].copy_from_slice(&(data.len() as u64).to_le_bytes());
        p[payload..].copy_from_slice(data); p
    }
    #[test] fn parses_and_reads_range() {
        let p=package(); let e=ResourceIndex::parse(&p).unwrap().get(ResourceId(7)).unwrap(); let mut b=[0;3];
        assert_eq!(read_range(&p,e,2,&mut b).unwrap(),3); assert_eq!(&b,b"cde");
    }
    #[test] fn rejects_invalid_header_and_range() {
        let mut p=package(); p[0]=0; assert_eq!(ResourceIndex::parse(&p).unwrap_err(),ResourceError::InvalidHeader);
        let p=package(); let e=ResourceIndex::parse(&p).unwrap().get(ResourceId(7)).unwrap(); let mut b=[0;2];
        assert_eq!(read_range(&p,e,7,&mut b),Err(ResourceError::RangeOutOfBounds));
    }
    #[test] fn lru_cache_evicts_and_bounds_memory() {
        let mut c=ChunkCache::new(6); assert!(c.insert(ResourceId(1),0,b"abc".to_vec()));
        assert!(c.insert(ResourceId(2),0,b"def".to_vec())); assert_eq!(c.get(ResourceId(1),0),Some(&b"abc"[..]));
        assert!(c.insert(ResourceId(3),0,b"ghi".to_vec())); assert_eq!(c.get(ResourceId(2),0),None);
        assert_eq!(c.used_bytes(),6); assert!(!c.insert(ResourceId(4),0,b"1234567".to_vec()));
    }
}

/// Seekable, file-backed package reads with bounded caller-owned buffers.
pub mod stream;
