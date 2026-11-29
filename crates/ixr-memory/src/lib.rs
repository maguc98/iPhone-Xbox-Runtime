//! Shared, thread-safe memory accounting for runtime-owned allocations.
//!
//! A budget is cheap to clone: clones share the same counters. Components
//! reserve bytes before taking ownership of memory and keep the returned
//! reservation for as long as that memory remains owned.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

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
/// Addresses are guest virtual addresses, never host pointers. This first
/// implementation owns one contiguous region; page-level mapping and
/// protection are intentionally deferred until the PE loader is integrated.
#[derive(Debug)]
pub struct GuestMemory {
    base_address: u64,
    bytes: Vec<u8>,
    _reservation: MemoryReservation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestMemoryError {
    AddressOverflow,
    OutOfBounds { address: u64, length: usize },
    AllocationFailed { bytes: usize },
    Budget(ReserveError),
}

impl fmt::Display for GuestMemoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AddressOverflow => f.write_str("guest address range overflow"),
            Self::OutOfBounds { address, length } => write!(f, "guest memory range {address:#x}+{length} out of bounds"),
            Self::AllocationFailed { bytes } => write!(f, "could not allocate {bytes} bytes for guest memory"),
            Self::Budget(error) => write!(f, "guest memory budget reservation failed: {error}"),
        }
    }
}
impl std::error::Error for GuestMemoryError {}

impl Clone for GuestMemory {
    fn clone(&self) -> Self {
        let budget = MemoryBudget::new(self.bytes.len());
        let mut cloned = Self::try_new(&budget, self.base_address, self.bytes.len())
            .expect("could not allocate cloned guest memory");
        cloned.bytes.copy_from_slice(&self.bytes);
        cloned
    }
}

impl PartialEq for GuestMemory {
    fn eq(&self, other: &Self) -> bool {
        self.base_address == other.base_address && self.bytes == other.bytes
    }
}

impl Eq for GuestMemory {}

impl GuestMemory {
    /// Creates a zero-filled guest region, reserving its full size before allocation.
    pub fn try_new(budget: &MemoryBudget, base_address: u64, size: usize) -> Result<Self, GuestMemoryError> {
        base_address.checked_add(size as u64).ok_or(GuestMemoryError::AddressOverflow)?;
        let reservation = budget.try_reserve(size).map_err(GuestMemoryError::Budget)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).map_err(|_| GuestMemoryError::AllocationFailed { bytes: size })?;
        bytes.resize(size, 0);
        Ok(Self { base_address, bytes, _reservation: reservation })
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
        let start = usize::try_from(address - self.base_address).map_err(|_| GuestMemoryError::AddressOverflow)?;
        let end = start.checked_add(length).ok_or(GuestMemoryError::AddressOverflow)?;
        Ok(start..end)
    }

    pub fn read(&self, address: u64, output: &mut [u8]) -> Result<(), GuestMemoryError> {
        let range = self.range(address, output.len())?;
        output.copy_from_slice(&self.bytes[range]);
        Ok(())
    }

    pub fn write(&mut self, address: u64, input: &[u8]) -> Result<(), GuestMemoryError> {
        let range = self.range(address, input.len())?;
        self.bytes[range].copy_from_slice(input);
        Ok(())
    }

    pub fn fill(&mut self, address: u64, length: usize, value: u8) -> Result<(), GuestMemoryError> {
        let range = self.range(address, length)?;
        self.bytes[range].fill(value);
        Ok(())
    }

    /// Exposes read-only bytes for diagnostics and controlled loader validation.
    pub fn as_slice(&self) -> &[u8] { &self.bytes }

    /// Exposes the bounded backing slice for interpreter and loader hot paths.
    /// The returned slice cannot address memory outside this allocated region.
    pub fn as_mut_slice(&mut self) -> &mut [u8] { &mut self.bytes }
}

#[cfg(test)]
mod guest_memory_tests {
    use super::*;

    #[test]
    fn guest_memory_reserves_budget_and_supports_checked_io() {
        let budget = MemoryBudget::new(64);
        let mut memory = GuestMemory::try_new(&budget, 0x1000, 32).unwrap();
        assert_eq!(budget.used_bytes(), 32);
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
