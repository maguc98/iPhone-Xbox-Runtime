//! Shared, thread-safe memory accounting for runtime-owned allocations.
//!
//! A budget is cheap to clone: clones share the same counters. Components
//! reserve bytes before taking ownership of memory and keep the returned
//! reservation for as long as that memory remains owned.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Page granularity used by guest virtual-memory protection metadata.
pub const GUEST_PAGE_SIZE: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestMemoryAccess {
    Read,
    Write,
    Execute,
}

/// Compact page permissions. One byte is reserved per guest page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct GuestPageProtection(u8);

impl GuestPageProtection {
    pub const NONE: Self = Self(0);
    pub const READ: Self = Self(0b001);
    pub const WRITE: Self = Self(0b010);
    pub const EXECUTE: Self = Self(0b100);
    pub const READ_WRITE: Self = Self(0b011);
    pub const READ_EXECUTE: Self = Self(0b101);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn allows(self, access: GuestMemoryAccess) -> bool {
        let required = match access {
            GuestMemoryAccess::Read => Self::READ.0,
            GuestMemoryAccess::Write => Self::WRITE.0,
            GuestMemoryAccess::Execute => Self::EXECUTE.0,
        };
        self.0 & required == required
    }
}

#[derive(Debug)]
struct BudgetInner {
    limit_bytes: usize,
    used_bytes: AtomicUsize,
    peak_bytes: AtomicUsize,
}

/// A shared memory budget. Clones refer to the same live and peak counters.
#[derive(Debug, Clone)]
pub struct MemoryBudget {
    inner: Arc<BudgetInner>,
}

/// Returned when a reservation would exceed the configured budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReserveError {
    pub limit_bytes: usize,
    pub used_bytes: usize,
    pub requested_bytes: usize,
}

impl fmt::Display for ReserveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "memory budget exceeded: used {} + requested {} > limit {} bytes",
            self.used_bytes, self.requested_bytes, self.limit_bytes
        )
    }
}

impl std::error::Error for ReserveError {}

/// Errors produced by guest-region allocation, bounds and page protection checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestMemoryError {
    AddressOverflow,
    OutOfBounds { address: u64, length: usize },
    RegionOverlap { address: u64, size: usize },
    UnalignedProtectionBase { base: u64 },
    ProtectionViolation { address: u64, length: usize, access: GuestMemoryAccess },
    WritableExecutableProtection { address: u64, length: usize },
    AllocationFailed { bytes: usize },
    Budget(ReserveError),
}

impl fmt::Display for GuestMemoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AddressOverflow => f.write_str("guest address range overflow"),
            Self::OutOfBounds { address, length } => {
                write!(f, "guest memory range {address:#x}+{length} out of bounds")
            }
            Self::RegionOverlap { address, size } => {
                write!(f, "guest memory region {address:#x}+{size} overlaps an existing mapping")
            }
            Self::UnalignedProtectionBase { base } => {
                write!(f, "guest region base {base:#x} is not aligned to {GUEST_PAGE_SIZE}-byte pages")
            }
            Self::ProtectionViolation { address, length, access } => {
                write!(f, "guest memory {access:?} access {address:#x}+{length} violates page protection")
            }
            Self::WritableExecutableProtection { address, length } => {
                write!(f, "guest memory protection {address:#x}+{length} would create a writable executable page")
            }
            Self::AllocationFailed { bytes } => {
                write!(f, "could not allocate {bytes} bytes for guest memory")
            }
            Self::Budget(error) => write!(f, "guest memory budget reservation failed: {error}"),
        }
    }
}

impl std::error::Error for GuestMemoryError {}


impl MemoryBudget {
    pub fn new(limit_bytes: usize) -> Self {
        Self {
            inner: Arc::new(BudgetInner {
                limit_bytes,
                used_bytes: AtomicUsize::new(0),
                peak_bytes: AtomicUsize::new(0),
            }),
        }
    }

    pub fn limit_bytes(&self) -> usize {
        self.inner.limit_bytes
    }

    /// Bytes currently covered by live reservations.
    pub fn used_bytes(&self) -> usize {
        self.inner.used_bytes.load(Ordering::Acquire)
    }

    /// Highest concurrently reserved byte count observed so far.
    pub fn peak_bytes(&self) -> usize {
        self.inner.peak_bytes.load(Ordering::Acquire)
    }

    pub fn available_bytes(&self) -> usize {
        self.limit_bytes().saturating_sub(self.used_bytes())
    }

    /// A non-mutating capacity check, retained for simple policy decisions.
    pub fn allows(&self, current_bytes: usize, additional_bytes: usize) -> bool {
        current_bytes
            .checked_add(additional_bytes)
            .is_some_and(|total| total <= self.limit_bytes())
    }

    /// Reserves bytes atomically across every clone of this budget.
    pub fn try_reserve(&self, bytes: usize) -> Result<MemoryReservation, ReserveError> {
        reserve_inner(&self.inner, bytes)?;
        Ok(MemoryReservation {
            inner: Arc::clone(&self.inner),
            bytes,
        })
    }
}

/// An RAII reservation. Dropping it returns its bytes to the shared budget.
#[derive(Debug)]
pub struct MemoryReservation {
    inner: Arc<BudgetInner>,
    bytes: usize,
}

impl MemoryReservation {
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Changes the reservation size. A failed growth leaves it unchanged.
    pub fn resize(&mut self, new_bytes: usize) -> Result<(), ReserveError> {
        if new_bytes > self.bytes {
            reserve_inner(&self.inner, new_bytes - self.bytes)?;
        } else if new_bytes < self.bytes {
            self.inner
                .used_bytes
                .fetch_sub(self.bytes - new_bytes, Ordering::AcqRel);
        }
        self.bytes = new_bytes;
        Ok(())
    }
}

impl Drop for MemoryReservation {
    fn drop(&mut self) {
        self.inner
            .used_bytes
            .fetch_sub(self.bytes, Ordering::AcqRel);
    }
}


/// A bounded linear guest address space backed by a budget-reserved allocation.
///
/// Addresses are guest virtual addresses, never host pointers. Page metadata is
/// included in the same reservation (one byte per 4 KiB page). New regions are
/// readable and writable but non-executable until explicitly protected.
#[derive(Debug)]
pub struct GuestMemory {
    base_address: u64,
    bytes: Vec<u8>,
    page_protections: Vec<GuestPageProtection>,
    _reservation: MemoryReservation,
}

impl PartialEq for GuestMemory {
    fn eq(&self, other: &Self) -> bool {
        self.base_address == other.base_address
            && self.bytes == other.bytes
            && self.page_protections == other.page_protections
    }
}

impl Eq for GuestMemory {}

impl GuestMemory {
    /// Creates a zero-filled guest region, reserving bytes and page metadata first.
    pub fn try_new(budget: &MemoryBudget, base_address: u64, size: usize) -> Result<Self, GuestMemoryError> {
        let size_u64 = u64::try_from(size).map_err(|_| GuestMemoryError::AddressOverflow)?;
        base_address.checked_add(size_u64).ok_or(GuestMemoryError::AddressOverflow)?;
        let page_count = size / GUEST_PAGE_SIZE
            + if size % GUEST_PAGE_SIZE == 0 { 0 } else { 1 };
        let metadata_bytes = page_count
            .checked_mul(std::mem::size_of::<GuestPageProtection>())
            .ok_or(GuestMemoryError::AddressOverflow)?;
        let reserved_bytes = size.checked_add(metadata_bytes)
            .ok_or(GuestMemoryError::AddressOverflow)?;
        let reservation = budget.try_reserve(reserved_bytes).map_err(GuestMemoryError::Budget)?;

        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size)
            .map_err(|_| GuestMemoryError::AllocationFailed { bytes: size })?;
        bytes.resize(size, 0);

        let mut page_protections = Vec::new();
        page_protections.try_reserve_exact(page_count)
            .map_err(|_| GuestMemoryError::AllocationFailed { bytes: metadata_bytes })?;
        page_protections.resize(page_count, GuestPageProtection::READ_WRITE);

        Ok(Self { base_address, bytes, page_protections, _reservation: reservation })
    }

    pub fn base_address(&self) -> u64 { self.base_address }
    pub fn size(&self) -> usize { self.bytes.len() }
    pub fn end_address(&self) -> u64 { self.base_address + self.bytes.len() as u64 }

    /// Returns true when the complete range lies inside this guest region.
    pub fn contains(&self, address: u64, length: usize) -> bool {
        let Some(end) = address.checked_add(length as u64) else { return false; };
        address >= self.base_address && end <= self.end_address()
    }

    fn range(&self, address: u64, length: usize) -> Result<std::ops::Range<usize>, GuestMemoryError> {
        if !self.contains(address, length) {
            return Err(GuestMemoryError::OutOfBounds { address, length });
        }
        let start = usize::try_from(address - self.base_address)
            .map_err(|_| GuestMemoryError::AddressOverflow)?;
        let end = start.checked_add(length).ok_or(GuestMemoryError::AddressOverflow)?;
        Ok(start..end)
    }

    /// Returns the current protection of the page containing one guest address.
    pub fn protection_at(&self, address: u64) -> Result<GuestPageProtection, GuestMemoryError> {
        let range = self.range(address, 1)?;
        let page = range.start / GUEST_PAGE_SIZE;
        self.page_protections.get(page).copied().ok_or(GuestMemoryError::AddressOverflow)
    }

    /// Checks every page touched by a range. A zero-length access touches no page.
    pub fn check_access(
        &self,
        address: u64,
        length: usize,
        access: GuestMemoryAccess,
    ) -> Result<(), GuestMemoryError> {
        let range = self.range(address, length)?;
        if range.is_empty() {
            return Ok(());
        }
        let first_page = range.start / GUEST_PAGE_SIZE;
        let last_page = (range.end - 1) / GUEST_PAGE_SIZE;
        for page in first_page..=last_page {
            if !self.page_protections.get(page)
                .is_some_and(|protection| protection.allows(access))
            {
                return Err(GuestMemoryError::ProtectionViolation { address, length, access });
            }
        }
        Ok(())
    }

    /// Replaces permissions for every page touched by the range.
    /// Guest regions must begin on a page boundary; partial-page ranges protect
    /// the whole page, matching ordinary virtual-memory protection semantics.
    pub fn protect_range(
        &mut self,
        address: u64,
        length: usize,
        protection: GuestPageProtection,
    ) -> Result<(), GuestMemoryError> {
        self.update_protection(address, length, protection, false)
    }

    /// Adds permissions to every page touched by the range. This is useful when
    /// section ranges share a page: rights are combined instead of overwritten.
    pub fn grant_range(
        &mut self,
        address: u64,
        length: usize,
        protection: GuestPageProtection,
    ) -> Result<(), GuestMemoryError> {
        self.update_protection(address, length, protection, true)
    }

    fn update_protection(
        &mut self,
        address: u64,
        length: usize,
        protection: GuestPageProtection,
        merge: bool,
    ) -> Result<(), GuestMemoryError> {
        if protection.allows(GuestMemoryAccess::Write)
            && protection.allows(GuestMemoryAccess::Execute)
        {
            return Err(GuestMemoryError::WritableExecutableProtection { address, length });
        }
        if self.base_address % GUEST_PAGE_SIZE as u64 != 0 {
            return Err(GuestMemoryError::UnalignedProtectionBase { base: self.base_address });
        }
        let range = self.range(address, length)?;
        if range.is_empty() {
            return Ok(());
        }
        let first_page = range.start / GUEST_PAGE_SIZE;
        let last_page = (range.end - 1) / GUEST_PAGE_SIZE;

        // Validate the full range before changing any page, so a conflict
        // cannot leave a partially updated protection map.
        if merge {
            for page in first_page..=last_page {
                let current = *self.page_protections.get(page)
                    .ok_or(GuestMemoryError::AddressOverflow)?;
                let combined = current.union(protection);
                if combined.allows(GuestMemoryAccess::Write)
                    && combined.allows(GuestMemoryAccess::Execute)
                {
                    return Err(GuestMemoryError::WritableExecutableProtection { address, length });
                }
            }
        }
        for page in first_page..=last_page {
            let slot = self.page_protections.get_mut(page)
                .ok_or(GuestMemoryError::AddressOverflow)?;
            *slot = if merge { slot.union(protection) } else { protection };
        }
        Ok(())
    }

    pub fn read(&self, address: u64, output: &mut [u8]) -> Result<(), GuestMemoryError> {
        self.check_access(address, output.len(), GuestMemoryAccess::Read)?;
        let range = self.range(address, output.len())?;
        output.copy_from_slice(&self.bytes[range]);
        Ok(())
    }

    /// Reads instruction bytes. Execute access is checked independently of data reads.
    pub fn fetch(&self, address: u64, output: &mut [u8]) -> Result<(), GuestMemoryError> {
        self.check_access(address, output.len(), GuestMemoryAccess::Execute)?;
        let range = self.range(address, output.len())?;
        output.copy_from_slice(&self.bytes[range]);
        Ok(())
    }

    pub fn write(&mut self, address: u64, input: &[u8]) -> Result<(), GuestMemoryError> {
        self.check_access(address, input.len(), GuestMemoryAccess::Write)?;
        let range = self.range(address, input.len())?;
        self.bytes[range].copy_from_slice(input);
        Ok(())
    }

    pub fn fill(&mut self, address: u64, length: usize, value: u8) -> Result<(), GuestMemoryError> {
        self.check_access(address, length, GuestMemoryAccess::Write)?;
        let range = self.range(address, length)?;
        self.bytes[range].fill(value);
        Ok(())
    }

    /// Exposes read-only bytes for diagnostics and controlled loader validation.
    /// This host-side inspection API does not model a guest CPU memory access.
    pub fn as_slice(&self) -> &[u8] { &self.bytes }
}

/// A bounded collection of non-overlapping guest virtual-memory regions.
///
/// Each region owns its own budget reservation. Reads and writes must fit
/// wholly inside one mapped region; cross-region accesses are rejected rather
/// than silently spanning unrelated allocations.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct GuestAddressSpace {
    regions: Vec<GuestMemory>,
}

impl GuestAddressSpace {
    pub fn new() -> Self { Self { regions: Vec::new() } }

    pub fn region_count(&self) -> usize { self.regions.len() }
    pub fn is_empty(&self) -> bool { self.regions.is_empty() }

    /// Maps a zero-filled region after checking arithmetic, overlap and budget.
    /// The returned region can be populated by the PE mapper or resource loader.
    pub fn map_region(
        &mut self,
        budget: &MemoryBudget,
        base_address: u64,
        size: usize,
    ) -> Result<&mut GuestMemory, GuestMemoryError> {
        let end = base_address.checked_add(size as u64)
            .ok_or(GuestMemoryError::AddressOverflow)?;
        if self.regions.iter().any(|region| {
            base_address < region.end_address() && region.base_address() < end
        }) {
            return Err(GuestMemoryError::RegionOverlap { address: base_address, size });
        }
        let region = GuestMemory::try_new(budget, base_address, size)?;
        self.regions.push(region);
        Ok(self.regions.last_mut().expect("region was just inserted"))
    }

    /// Finds a region with exactly the supplied base and length.
    pub fn region_mut(&mut self, base_address: u64, size: usize) -> Option<&mut GuestMemory> {
        self.regions.iter_mut().find(|region| {
            region.base_address() == base_address && region.size() == size
        })
    }

    /// Unmaps one region only when both its base and size match exactly.
    /// Dropping the returned allocation releases its shared-budget reservation.
    pub fn unmap_region(&mut self, base_address: u64, size: usize) -> bool {
        let Some(index) = self.regions.iter().position(|region| {
            region.base_address() == base_address && region.size() == size
        }) else {
            return false;
        };
        drop(self.regions.remove(index));
        true
    }

    /// True when the proposed virtual range intersects any mapped region.
    pub fn overlaps(&self, base_address: u64, size: usize) -> bool {
        let Some(end) = base_address.checked_add(size as u64) else { return true; };
        self.regions.iter().any(|region| {
            base_address < region.end_address() && region.base_address() < end
        })
    }

    /// True only when the complete range belongs to one mapped region.
    pub fn contains(&self, address: u64, length: usize) -> bool {
        self.regions.iter().any(|region| region.contains(address, length))
    }

    fn find_region(&self, address: u64, length: usize) -> Result<&GuestMemory, GuestMemoryError> {
        self.regions.iter().find(|region| region.contains(address, length))
            .ok_or(GuestMemoryError::OutOfBounds { address, length })
    }

    fn find_region_mut(&mut self, address: u64, length: usize) -> Result<&mut GuestMemory, GuestMemoryError> {
        self.regions.iter_mut().find(|region| region.contains(address, length))
            .ok_or(GuestMemoryError::OutOfBounds { address, length })
    }

    pub fn read(&self, address: u64, output: &mut [u8]) -> Result<(), GuestMemoryError> {
        self.find_region(address, output.len())?.read(address, output)
    }

    pub fn write(&mut self, address: u64, input: &[u8]) -> Result<(), GuestMemoryError> {
        self.find_region_mut(address, input.len())?.write(address, input)
    }

    pub fn fill(&mut self, address: u64, length: usize, value: u8) -> Result<(), GuestMemoryError> {
        self.find_region_mut(address, length)?.fill(address, length, value)
    }

    pub fn fetch(&self, address: u64, output: &mut [u8]) -> Result<(), GuestMemoryError> {
        self.find_region(address, output.len())?.fetch(address, output)
    }

    pub fn check_access(
        &self,
        address: u64,
        length: usize,
        access: GuestMemoryAccess,
    ) -> Result<(), GuestMemoryError> {
        self.find_region(address, length)?.check_access(address, length, access)
    }

    pub fn protection_at(&self, address: u64) -> Result<GuestPageProtection, GuestMemoryError> {
        self.find_region(address, 1)?.protection_at(address)
    }

    pub fn protect_range(
        &mut self,
        address: u64,
        length: usize,
        protection: GuestPageProtection,
    ) -> Result<(), GuestMemoryError> {
        self.find_region_mut(address, length)?.protect_range(address, length, protection)
    }

    pub fn grant_range(
        &mut self,
        address: u64,
        length: usize,
        protection: GuestPageProtection,
    ) -> Result<(), GuestMemoryError> {
        self.find_region_mut(address, length)?.grant_range(address, length, protection)
    }

    /// Compatibility view of the first mapped region; use read/write for
    /// address-space-wide access when more than one region is present.
    pub fn as_slice(&self) -> &[u8] {
        self.regions.first().map(GuestMemory::as_slice).unwrap_or(&[])
    }

    pub fn base_address(&self) -> u64 {
        self.regions.first().map(GuestMemory::base_address).unwrap_or(0)
    }

    pub fn size(&self) -> usize {
        self.regions.first().map(GuestMemory::size).unwrap_or(0)
    }
}

#[cfg(test)]
mod guest_memory_tests {
    use super::*;

    #[test]
    fn guest_memory_reserves_budget_and_supports_checked_io() {
        let budget = MemoryBudget::new(64);
        let mut memory = GuestMemory::try_new(&budget, 0x1000, 32).unwrap();
        assert_eq!(budget.used_bytes(), 33);
        assert!(memory.contains(0x1000, 32));
        assert!(!memory.contains(0x0fff, 1));
        memory.write(0x1004, b"IXR").unwrap();
        let mut output = [0; 3];
        memory.read(0x1004, &mut output).unwrap();
        assert_eq!(&output, b"IXR");
        memory.fill(0x1004, 3, 0xA5).unwrap();
        memory.read(0x1004, &mut output).unwrap();
        assert_eq!(output, [0xA5; 3]);
        assert!(matches!(memory.write(0x101f, b"xx"), Err(GuestMemoryError::OutOfBounds { .. })));
        drop(memory);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn guest_address_space_maps_regions_and_rejects_overlap_and_cross_region_access() {
        let budget = MemoryBudget::new(128);
        let mut space = GuestAddressSpace::new();
        space.map_region(&budget, 0x1000, 32).unwrap();
        space.map_region(&budget, 0x7000, 64).unwrap();
        assert_eq!(space.region_count(), 2);
        assert_eq!(budget.used_bytes(), 98);
        assert!(space.contains(0x1000, 32));
        assert!(space.contains(0x7000, 64));
        assert!(!space.contains(0x101f, 2));
        assert!(matches!(
            space.map_region(&budget, 0x1010, 32),
            Err(GuestMemoryError::RegionOverlap { .. })
        ));
        let mut first = [0_u8; 3];
        space.write(0x1004, b"IXR").unwrap();
        space.read(0x1004, &mut first).unwrap();
        assert_eq!(&first, b"IXR");
        assert!(matches!(
            space.read(0x101f, &mut [0_u8; 2]),
            Err(GuestMemoryError::OutOfBounds { .. })
        ));
        drop(space);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn unmapping_exact_region_releases_only_that_region_budget() {
        let budget = MemoryBudget::new(128);
        let mut space = GuestAddressSpace::new();
        space.map_region(&budget, 0x1000, 32).unwrap();
        space.map_region(&budget, 0x7000, 64).unwrap();
        assert_eq!(budget.used_bytes(), 98);

        assert!(!space.unmap_region(0x1000, 31));
        assert_eq!(budget.used_bytes(), 98);
        assert!(space.unmap_region(0x1000, 32));
        assert_eq!(budget.used_bytes(), 65);
        assert_eq!(space.region_count(), 1);
        assert!(space.contains(0x7000, 64));

        assert!(space.unmap_region(0x7000, 64));
        assert_eq!(budget.used_bytes(), 0);
        assert!(space.is_empty());
    }

    #[test]
    fn page_protections_enforce_read_write_execute_and_merge_shared_page_rights() {
        let budget = MemoryBudget::new(0x2002);
        let mut memory = GuestMemory::try_new(&budget, 0x1_0000, 0x2000).unwrap();
        assert_eq!(budget.used_bytes(), 0x2002);

        memory.write(0x1_0000, b"code").unwrap();
        memory.protect_range(0x1_0000, 0x2000, GuestPageProtection::NONE).unwrap();
        memory.grant_range(0x1_0000, 0x1000, GuestPageProtection::READ_EXECUTE).unwrap();

        assert!(memory.check_access(0x1_0000, 4, GuestMemoryAccess::Read).is_ok());
        assert!(memory.check_access(0x1_0000, 4, GuestMemoryAccess::Execute).is_ok());
        assert!(matches!(
            memory.grant_range(0x1_0000, 1, GuestPageProtection::WRITE),
            Err(GuestMemoryError::WritableExecutableProtection { .. })
        ));
        assert!(matches!(
            memory.check_access(0x1_0000, 4, GuestMemoryAccess::Write),
            Err(GuestMemoryError::ProtectionViolation { .. })
        ));
        assert!(matches!(
            memory.write(0x1_1000, b"no"),
            Err(GuestMemoryError::ProtectionViolation { access: GuestMemoryAccess::Write, .. })
        ));
        assert!(matches!(
            memory.read(0x1_1000, &mut [0_u8; 1]),
            Err(GuestMemoryError::ProtectionViolation { access: GuestMemoryAccess::Read, .. })
        ));
        assert!(matches!(
            memory.fetch(0x1_1000, &mut [0_u8; 1]),
            Err(GuestMemoryError::ProtectionViolation { access: GuestMemoryAccess::Execute, .. })
        ));

        assert!(matches!(
            memory.write(0x1_0000, b"deny"),
            Err(GuestMemoryError::ProtectionViolation { access: GuestMemoryAccess::Write, .. })
        ));
    }

    #[test]
    fn guest_memory_reservation_precedes_and_limits_allocation() {
        let budget = MemoryBudget::new(16);
        assert!(matches!(GuestMemory::try_new(&budget, 0, 17), Err(GuestMemoryError::Budget(_))));
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn guest_memory_rejects_virtual_address_overflow() {
        let budget = MemoryBudget::new(32);
        assert!(matches!(GuestMemory::try_new(&budget, u64::MAX - 2, 8), Err(GuestMemoryError::AddressOverflow)));
    }
}

fn reserve_inner(inner: &BudgetInner, requested_bytes: usize) -> Result<(), ReserveError> {
    let mut used = inner.used_bytes.load(Ordering::Acquire);
    loop {
        let Some(next) = used.checked_add(requested_bytes) else {
            return Err(ReserveError {
                limit_bytes: inner.limit_bytes,
                used_bytes: used,
                requested_bytes,
            });
        };
        if next > inner.limit_bytes {
            return Err(ReserveError {
                limit_bytes: inner.limit_bytes,
                used_bytes: used,
                requested_bytes,
            });
        }

        match inner.used_bytes.compare_exchange_weak(
            used,
            next,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => {
                inner.peak_bytes.fetch_max(next, Ordering::AcqRel);
                return Ok(());
            }
            Err(actual) => used = actual,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_clones_enforce_one_atomic_limit() {
        let budget = MemoryBudget::new(100);
        let other = budget.clone();
        let reservation = budget.try_reserve(60).unwrap();

        assert_eq!(other.used_bytes(), 60);
        assert_eq!(other.available_bytes(), 40);
        assert!(matches!(
            other.try_reserve(41),
            Err(ReserveError { used_bytes: 60, .. })
        ));
        assert_eq!(budget.peak_bytes(), 60);
        drop(reservation);
        assert_eq!(other.used_bytes(), 0);
    }

    #[test]
    fn reservation_resize_is_transactional_and_drop_releases_bytes() {
        let budget = MemoryBudget::new(100);
        let mut reservation = budget.try_reserve(40).unwrap();

        reservation.resize(70).unwrap();
        assert_eq!(budget.used_bytes(), 70);

        assert!(reservation.resize(101).is_err());
        assert_eq!(reservation.bytes(), 70);
        assert_eq!(budget.used_bytes(), 70);

        reservation.resize(20).unwrap();
        assert_eq!(budget.used_bytes(), 20);
        drop(reservation);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn rejects_overflow_and_limit_excess() {
        let budget = MemoryBudget::new(100);
        assert!(budget.allows(40, 60));
        assert!(!budget.allows(40, 61));
        assert!(!budget.allows(usize::MAX, 1));
        assert!(budget.try_reserve(usize::MAX).is_err());
    }

    #[test]
    fn zero_byte_reservations_are_valid() {
        let budget = MemoryBudget::new(0);
        let reservation = budget.try_reserve(0).unwrap();
        assert_eq!(reservation.bytes(), 0);
        assert_eq!(budget.used_bytes(), 0);
    }
}
