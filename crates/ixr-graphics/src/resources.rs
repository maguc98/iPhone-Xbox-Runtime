//! Backend-neutral GPU resource descriptors and budgeted ownership.
//!
//! The byte counts here are logical payload estimates. A concrete backend may
//! allocate additional row padding, alignment, metadata, or driver-managed memory.

use std::fmt;

use ixr_memory::{MemoryBudget, MemoryReservation, ReserveError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferUsage {
    Vertex,
    Index,
    Uniform,
    Storage,
    Staging,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferDescriptor {
    pub length: usize,
    pub usage: BufferUsage,
}

impl BufferDescriptor {
    pub fn estimated_size_bytes(self) -> Result<usize, GraphicsError> {
        if self.length == 0 {
            return Err(GraphicsError::InvalidBufferLength);
        }
        Ok(self.length)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextureFormat {
    R8Unorm,
    Rg8Unorm,
    Rgba8Unorm,
    Bgra8Unorm,
    R16Float,
    Rg16Float,
    Rgba16Float,
    R32Float,
    Rg32Float,
    Rgba32Float,
}

impl TextureFormat {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::R8Unorm => 1,
            Self::Rg8Unorm | Self::R16Float => 2,
            Self::Rgba8Unorm | Self::Bgra8Unorm | Self::R32Float => 4,
            Self::Rg16Float => 4,
            Self::Rg32Float => 8,
            Self::Rgba16Float => 8,
            Self::Rgba32Float => 16,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextureUsage {
    Sampled,
    RenderTarget,
    Storage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureDescriptor {
    pub width: u32,
    pub height: u32,
    pub mip_levels: u8,
    pub array_length: u32,
    pub format: TextureFormat,
    pub usage: TextureUsage,
}

impl TextureDescriptor {
    /// Estimates tightly packed pixel payload across all mip levels and slices.
    ///
    /// This does not include backend-specific row alignment, tiling, metadata,
    /// multisampling, or driver allocations.
    pub fn estimated_size_bytes(self) -> Result<usize, GraphicsError> {
        if self.width == 0 || self.height == 0 || self.array_length == 0 {
            return Err(GraphicsError::InvalidTextureDimensions);
        }
        if self.mip_levels == 0 {
            return Err(GraphicsError::InvalidMipCount);
        }

        let largest_dimension = self.width.max(self.height);
        let max_mip_levels = (u32::BITS - largest_dimension.leading_zeros()) as u8;
        if self.mip_levels > max_mip_levels {
            return Err(GraphicsError::InvalidMipCount);
        }

        let bytes_per_pixel = self.format.bytes_per_pixel();
        let array_length = usize::try_from(self.array_length)
            .map_err(|_| GraphicsError::SizeOverflow)?;
        let mut total = 0usize;

        for level in 0..self.mip_levels {
            let shift = u32::from(level);
            let width = usize::try_from((self.width >> shift).max(1))
                .map_err(|_| GraphicsError::SizeOverflow)?;
            let height = usize::try_from((self.height >> shift).max(1))
                .map_err(|_| GraphicsError::SizeOverflow)?;
            let level_bytes = width
                .checked_mul(height)
                .and_then(|pixels| pixels.checked_mul(array_length))
                .and_then(|pixels| pixels.checked_mul(bytes_per_pixel))
                .ok_or(GraphicsError::SizeOverflow)?;
            total = total
                .checked_add(level_bytes)
                .ok_or(GraphicsError::SizeOverflow)?;
        }

        Ok(total)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendError {
    pub message: String,
}

impl BackendError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BackendError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphicsError {
    InvalidBufferLength,
    InvalidTextureDimensions,
    InvalidMipCount,
    SizeOverflow,
    BudgetExceeded(ReserveError),
    Backend(BackendError),
}

impl fmt::Display for GraphicsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBufferLength => f.write_str("GPU buffer length must be non-zero"),
            Self::InvalidTextureDimensions => {
                f.write_str("GPU texture dimensions and array length must be non-zero")
            }
            Self::InvalidMipCount => f.write_str("GPU texture mip count is invalid"),
            Self::SizeOverflow => f.write_str("GPU resource size calculation overflowed"),
            Self::BudgetExceeded(error) => write!(f, "{error}"),
            Self::Backend(error) => write!(f, "graphics backend error: {error}"),
        }
    }
}

impl std::error::Error for GraphicsError {}

/// Minimal allocation boundary implemented by a concrete graphics backend.
///
/// The first native implementation is intended to be Metal. Command submission,
/// pipelines, shader translation, and synchronization are deliberately separate
/// follow-up work rather than implied by this allocation interface.
pub trait GraphicsBackend {
    type Buffer;
    type Texture;

    fn create_buffer(
        &self,
        descriptor: BufferDescriptor,
    ) -> Result<Self::Buffer, BackendError>;

    fn create_texture(
        &self,
        descriptor: TextureDescriptor,
    ) -> Result<Self::Texture, BackendError>;
}

/// Owns a backend object and the reservation that accounts for its payload.
#[derive(Debug)]
pub struct BudgetedResource<T> {
    resource: T,
    size_bytes: usize,
    // The resource field is declared first so the backend object is dropped
    // before its reservation is returned to the shared runtime budget.
    _reservation: MemoryReservation,
}

impl<T> BudgetedResource<T> {
    pub fn resource(&self) -> &T {
        &self.resource
    }

    pub fn size_bytes(&self) -> usize {
        self.size_bytes
    }
}

pub type BudgetedBuffer<T> = BudgetedResource<T>;
pub type BudgetedTexture<T> = BudgetedResource<T>;

/// Creates backend resources only after their estimated payload fits the budget.
#[derive(Debug)]
pub struct GraphicsDevice<B> {
    backend: B,
    budget: MemoryBudget,
}

impl<B: GraphicsBackend> GraphicsDevice<B> {
    pub fn new(backend: B, budget: MemoryBudget) -> Self {
        Self { backend, budget }
    }

    pub fn budget(&self) -> &MemoryBudget {
        &self.budget
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn create_buffer(
        &self,
        descriptor: BufferDescriptor,
    ) -> Result<BudgetedBuffer<B::Buffer>, GraphicsError> {
        let size_bytes = descriptor.estimated_size_bytes()?;
        let reservation = self
            .budget
            .try_reserve(size_bytes)
            .map_err(GraphicsError::BudgetExceeded)?;
        let resource = self
            .backend
            .create_buffer(descriptor)
            .map_err(GraphicsError::Backend)?;

        Ok(BudgetedResource {
            resource,
            size_bytes,
            _reservation: reservation,
        })
    }

    pub fn create_texture(
        &self,
        descriptor: TextureDescriptor,
    ) -> Result<BudgetedTexture<B::Texture>, GraphicsError> {
        let size_bytes = descriptor.estimated_size_bytes()?;
        let reservation = self
            .budget
            .try_reserve(size_bytes)
            .map_err(GraphicsError::BudgetExceeded)?;
        let resource = self
            .backend
            .create_texture(descriptor)
            .map_err(GraphicsError::Backend)?;

        Ok(BudgetedResource {
            resource,
            size_bytes,
            _reservation: reservation,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default)]
    struct TestBackend {
        allocations: AtomicUsize,
        fail: bool,
    }

    impl GraphicsBackend for TestBackend {
        type Buffer = BufferDescriptor;
        type Texture = TextureDescriptor;

        fn create_buffer(
            &self,
            descriptor: BufferDescriptor,
        ) -> Result<Self::Buffer, BackendError> {
            self.allocations.fetch_add(1, Ordering::Relaxed);
            if self.fail {
                return Err(BackendError::new("synthetic allocation failure"));
            }
            Ok(descriptor)
        }

        fn create_texture(
            &self,
            descriptor: TextureDescriptor,
        ) -> Result<Self::Texture, BackendError> {
            self.allocations.fetch_add(1, Ordering::Relaxed);
            if self.fail {
                return Err(BackendError::new("synthetic allocation failure"));
            }
            Ok(descriptor)
        }
    }

    fn texture(width: u32, height: u32, mip_levels: u8) -> TextureDescriptor {
        TextureDescriptor {
            width,
            height,
            mip_levels,
            array_length: 1,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::Sampled,
        }
    }

    #[test]
    fn texture_size_includes_every_mip_level() {
        assert_eq!(texture(4, 4, 3).estimated_size_bytes(), Ok(84));
    }

    #[test]
    fn texture_size_includes_array_slices_and_float_format_width() {
        let descriptor = TextureDescriptor {
            array_length: 2,
            format: TextureFormat::Rgba16Float,
            ..texture(2, 2, 1)
        };
        assert_eq!(descriptor.estimated_size_bytes(), Ok(64));
    }

    #[test]
    fn texture_descriptors_reject_zero_dimensions_and_invalid_mips() {
        assert_eq!(
            texture(0, 4, 1).estimated_size_bytes(),
            Err(GraphicsError::InvalidTextureDimensions)
        );
        assert_eq!(
            texture(4, 4, 0).estimated_size_bytes(),
            Err(GraphicsError::InvalidMipCount)
        );
        assert_eq!(
            texture(4, 4, 4).estimated_size_bytes(),
            Err(GraphicsError::InvalidMipCount)
        );
    }

    #[test]
    fn texture_size_overflow_is_rejected() {
        let descriptor = TextureDescriptor {
            width: u32::MAX,
            height: u32::MAX,
            mip_levels: 1,
            array_length: u32::MAX,
            format: TextureFormat::Rgba32Float,
            usage: TextureUsage::Storage,
        };
        assert_eq!(
            descriptor.estimated_size_bytes(),
            Err(GraphicsError::SizeOverflow)
        );
    }

    #[test]
    fn buffer_allocation_reserves_and_drop_releases_shared_budget() {
        let budget = MemoryBudget::new(128);
        let device = GraphicsDevice::new(TestBackend::default(), budget.clone());
        let buffer = device
            .create_buffer(BufferDescriptor {
                length: 96,
                usage: BufferUsage::Vertex,
            })
            .unwrap();

        assert_eq!(buffer.size_bytes(), 96);
        assert_eq!(budget.used_bytes(), 96);
        drop(buffer);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn texture_allocation_reserves_estimated_mip_payload() {
        let budget = MemoryBudget::new(100);
        let device = GraphicsDevice::new(TestBackend::default(), budget.clone());
        let texture = device.create_texture(texture(4, 4, 3)).unwrap();

        assert_eq!(texture.size_bytes(), 84);
        assert_eq!(budget.used_bytes(), 84);
    }

    #[test]
    fn shared_budget_rejects_allocation_before_backend_is_called() {
        let budget = MemoryBudget::new(32);
        let backend = TestBackend::default();
        let device = GraphicsDevice::new(backend, budget.clone());

        let error = device
            .create_buffer(BufferDescriptor {
                length: 64,
                usage: BufferUsage::Storage,
            })
            .unwrap_err();

        assert!(matches!(error, GraphicsError::BudgetExceeded(_)));
        assert_eq!(device.backend().allocations.load(Ordering::Relaxed), 0);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn backend_failure_releases_the_prior_reservation() {
        let budget = MemoryBudget::new(64);
        let backend = TestBackend {
            allocations: AtomicUsize::new(0),
            fail: true,
        };
        let device = GraphicsDevice::new(backend, budget.clone());

        let result = device.create_buffer(BufferDescriptor {
            length: 48,
            usage: BufferUsage::Uniform,
        });
        assert!(matches!(result, Err(GraphicsError::Backend(_))));
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn texture_and_buffer_reservations_share_budget_and_release_independently() {
        let budget = MemoryBudget::new(256);
        let device = GraphicsDevice::new(TestBackend::default(), budget.clone());
        let texture = device.create_texture(texture(4, 4, 1)).unwrap();
        let buffer = device
            .create_buffer(BufferDescriptor {
                length: 192,
                usage: BufferUsage::Storage,
            })
            .unwrap();

        assert_eq!(texture.size_bytes(), 64);
        assert_eq!(buffer.size_bytes(), 192);
        assert_eq!(budget.used_bytes(), 256);

        drop(buffer);
        assert_eq!(budget.used_bytes(), 64);
        drop(texture);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn rejected_second_gpu_allocation_preserves_first_live_reservation() {
        let budget = MemoryBudget::new(96);
        let device = GraphicsDevice::new(TestBackend::default(), budget.clone());
        let texture = device.create_texture(texture(4, 4, 1)).unwrap();

        let error = device
            .create_buffer(BufferDescriptor {
                length: 33,
                usage: BufferUsage::Storage,
            })
            .unwrap_err();

        assert!(matches!(error, GraphicsError::BudgetExceeded(_)));
        assert_eq!(budget.used_bytes(), 64);
        drop(texture);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn invalid_buffer_is_rejected_before_reservation() {
        let budget = MemoryBudget::new(64);
        let device = GraphicsDevice::new(TestBackend::default(), budget.clone());

        assert_eq!(
            device
                .create_buffer(BufferDescriptor {
                    length: 0,
                    usage: BufferUsage::Index,
                })
                .unwrap_err(),
            GraphicsError::InvalidBufferLength
        );
        assert_eq!(budget.used_bytes(), 0);
    }
}
