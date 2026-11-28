//! Native Apple Metal backend and offscreen rendering diagnostics (iOS).
//!
//! The diagnostic path renders into a CPU-readable BGRA8 texture so a caller
//! can inspect pixels after the GPU command buffer has completed.

use metal::{
    Device, MTLResourceOptions, MTLStorageMode, MTLTextureType, MTLTextureUsage,
    MTLPixelFormat, TextureDescriptor as MetalTextureDescriptor,
};

use crate::{
    BackendError, BufferDescriptor, BufferUsage, GraphicsBackend, TextureDescriptor,
    TextureFormat, TextureUsage,
};
use ixr_memory::MemoryBudget;

const MAX_DIAGNOSTIC_READBACK_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug)]
pub struct MetalBackend {
    device: Device,
    command_queue: metal::CommandQueue,
}

impl MetalBackend {
    pub fn new() -> Result<Self, BackendError> {
        let device = Device::system_default()
            .ok_or_else(|| BackendError::new("Metal is unavailable on this device"))?;
        let command_queue = device.new_command_queue();
        Ok(Self { device, command_queue })
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    pub fn name(&self) -> String {
        self.device.name().to_string()
    }

    /// Returns the native command queue used by this backend.
    pub fn command_queue(&self) -> &metal::CommandQueue {
        &self.command_queue
    }

    /// Submits an empty command buffer and waits for completion.
    /// This verifies command submission only; it does not render.
    pub fn submit_empty_command_buffer(&self) {
        let command_buffer = self.command_queue.new_command_buffer();
        command_buffer.commit();
        command_buffer.wait_until_completed();
    }

    /// Renders a self-authored RGB triangle into an offscreen BGRA8 texture.
    ///
    /// This is a diagnostic path, not a production renderer: it compiles the
    /// embedded MSL source for each call, clears the target, draws three
    /// generated vertices, submits the command buffer and waits synchronously.
    pub fn render_test_triangle(
        &self,
        width: u32,
        height: u32,
    ) -> Result<MetalTexture, BackendError> {
        let target_descriptor = TextureDescriptor {
            width,
            height,
            mip_levels: 1,
            array_length: 1,
            format: TextureFormat::Bgra8Unorm,
            usage: TextureUsage::RenderTarget,
        };
        target_descriptor
            .estimated_size_bytes()
            .map_err(|error| BackendError::new(error.to_string()))?;

        let target = self.create_texture(target_descriptor)?;

        let compile_options = metal::CompileOptions::new();
        let library = self
            .device
            .new_library_with_source(
                include_str!("../shaders/test_triangle.metal"),
                &compile_options,
            )
            .map_err(|error| {
                BackendError::new(format!("Metal test shader compilation failed: {error}"))
            })?;
        let vertex_function = library
            .get_function("ixr_triangle_vertex", None)
            .map_err(|error| {
                BackendError::new(format!("Metal vertex function lookup failed: {error}"))
            })?;
        let fragment_function = library
            .get_function("ixr_triangle_fragment", None)
            .map_err(|error| {
                BackendError::new(format!("Metal fragment function lookup failed: {error}"))
            })?;

        let pipeline_descriptor = metal::RenderPipelineDescriptor::new();
        pipeline_descriptor.set_vertex_function(Some(&vertex_function));
        pipeline_descriptor.set_fragment_function(Some(&fragment_function));
        let pipeline_color = pipeline_descriptor
            .color_attachments()
            .object_at(0)
            .ok_or_else(|| BackendError::new("Metal pipeline has no color attachment slot"))?;
        pipeline_color.set_pixel_format(MTLPixelFormat::BGRA8Unorm);

        let pipeline = self
            .device
            .new_render_pipeline_state(&pipeline_descriptor)
            .map_err(|error| {
                BackendError::new(format!("Metal test render pipeline creation failed: {error}"))
            })?;

        let render_pass = metal::RenderPassDescriptor::new();
        let color_attachment = render_pass
            .color_attachments()
            .object_at(0)
            .ok_or_else(|| BackendError::new("Metal render pass has no color attachment slot"))?;
        color_attachment.set_texture(Some(&target.texture));
        color_attachment.set_load_action(metal::MTLLoadAction::Clear);
        color_attachment.set_store_action(metal::MTLStoreAction::Store);
        color_attachment.set_clear_color(metal::MTLClearColor::new(0.035, 0.055, 0.09, 1.0));

        let command_buffer = self.command_queue.new_command_buffer();
        let encoder = command_buffer.new_render_command_encoder(&render_pass);
        encoder.set_render_pipeline_state(&pipeline);
        encoder.draw_primitives(metal::MTLPrimitiveType::Triangle, 0, 3);
        encoder.end_encoding();

        command_buffer.commit();
        command_buffer.wait_until_completed();

        Ok(target)
    }

    /// Renders the triangle and copies the completed BGRA8 image into CPU memory.
    ///
    /// Readback is capped at 16 MiB to keep this diagnostic bounded on small
    /// devices. The command buffer is waited before the texture is read.
    pub fn render_test_triangle_and_readback(
        &self,
        width: u32,
        height: u32,
    ) -> Result<MetalTextureReadback, BackendError> {
        let width_usize = usize::try_from(width)
            .map_err(|_| BackendError::new("readback width does not fit in memory address space"))?;
        let height_usize = usize::try_from(height)
            .map_err(|_| BackendError::new("readback height does not fit in memory address space"))?;
        let byte_count = width_usize
            .checked_mul(height_usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| BackendError::new("BGRA8 readback size overflow"))?;
        if byte_count > MAX_DIAGNOSTIC_READBACK_BYTES {
            return Err(BackendError::new(format!(
                "BGRA8 CPU pixel transfer exceeds the {} MiB diagnostic limit",
                MAX_DIAGNOSTIC_READBACK_BYTES / (1024 * 1024)
            )));
        }

        let texture = self.render_test_triangle(width, height)?;
        let pixels_bgra8 = texture.read_bgra8_pixels()?;
        Ok(MetalTextureReadback {
            width,
            height,
            pixels_bgra8,
        })
    }

    /// Runs the triangle diagnostic and verifies that a center pixel differs
    /// from the cleared corner pixel. CI target compilation alone cannot
    /// execute this GPU operation.
    pub fn validate_test_triangle(
        &self,
        width: u32,
        height: u32,
    ) -> Result<MetalTriangleValidation, BackendError> {
        if width < 8 || height < 8 {
            return Err(BackendError::new(
                "triangle validation requires a target of at least 8x8 pixels",
            ));
        }

        let readback = self.render_test_triangle_and_readback(width, height)?;
        let clear_pixel_bgra8 = readback
            .pixel_bgra8(0, 0)
            .ok_or_else(|| BackendError::new("could not sample the clear-corner pixel"))?;
        let center_pixel_bgra8 = readback
            .pixel_bgra8(width / 2, height / 2)
            .ok_or_else(|| BackendError::new("could not sample the triangle center pixel"))?;

        if clear_pixel_bgra8 == center_pixel_bgra8 {
            return Err(BackendError::new(
                "Metal triangle validation failed: center pixel matches the cleared corner",
            ));
        }

        Ok(MetalTriangleValidation {
            width,
            height,
            clear_pixel_bgra8,
            center_pixel_bgra8,
        })
    }

    /// Validates the triangle while charging its render-target payload to the
    /// Runtime-wide memory budget. The reservation remains live until rendering
    /// and CPU readback finish, then is released automatically.
    ///
    /// This accounts for the target texture's estimated pixel payload. It does
    /// not claim to measure Metal driver metadata or other private allocations.
    pub fn validate_test_triangle_with_budget(
        &self,
        width: u32,
        height: u32,
        budget: &MemoryBudget,
    ) -> Result<MetalTriangleValidation, BackendError> {
        let descriptor = TextureDescriptor {
            width,
            height,
            mip_levels: 1,
            array_length: 1,
            format: TextureFormat::Bgra8Unorm,
            usage: TextureUsage::RenderTarget,
        };
        let target_bytes = descriptor
            .estimated_size_bytes()
            .map_err(|error| BackendError::new(error.to_string()))?;
        let _reservation = budget.try_reserve(target_bytes).map_err(|error| {
            BackendError::new(format!(
                "Metal diagnostic target rejected by shared Runtime memory budget: {error}"
            ))
        })?;

        self.validate_test_triangle(width, height)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetalTextureReadback {
    pub width: u32,
    pub height: u32,
    /// Tightly packed, row-major BGRA8 pixels.
    pub pixels_bgra8: Vec<u8>,
}

impl MetalTextureReadback {
    /// Returns one BGRA8 pixel, or None when the coordinates are outside the image.
    pub fn pixel_bgra8(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }

        let offset = (y as usize)
            .checked_mul(self.width as usize)?
            .checked_add(x as usize)?
            .checked_mul(4)?;
        let end = offset.checked_add(4)?;
        let pixel = self.pixels_bgra8.get(offset..end)?;
        Some([pixel[0], pixel[1], pixel[2], pixel[3]])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetalTriangleValidation {
    pub width: u32,
    pub height: u32,
    /// BGRA8 pixel at the top-left corner, expected to contain the clear color.
    pub clear_pixel_bgra8: [u8; 4],
    /// BGRA8 pixel at the center, expected to be covered by the triangle.
    pub center_pixel_bgra8: [u8; 4],
}

pub struct MetalBuffer {
    pub(crate) buffer: metal::Buffer,
    pub(crate) usage: BufferUsage,
}

impl std::fmt::Debug for MetalBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetalBuffer")
            .field("length", &self.buffer.length())
            .field("usage", &self.usage)
            .finish()
    }
}

impl MetalBuffer {
    pub fn length(&self) -> usize {
        usize::try_from(self.buffer.length()).unwrap_or(usize::MAX)
    }

    pub fn usage(&self) -> BufferUsage {
        self.usage
    }
}

pub struct MetalTexture {
    pub(crate) texture: metal::Texture,
    pub(crate) descriptor: TextureDescriptor,
}

impl std::fmt::Debug for MetalTexture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetalTexture")
            .field("width", &self.texture.width())
            .field("height", &self.texture.height())
            .field("format", &self.descriptor.format)
            .finish()
    }
}

impl MetalTexture {
    pub fn width(&self) -> u64 {
        self.texture.width()
    }

    pub fn height(&self) -> u64 {
        self.texture.height()
    }

    pub fn descriptor(&self) -> TextureDescriptor {
        self.descriptor
    }

    /// Borrows the underlying native Metal texture.
    pub fn native_texture(&self) -> &metal::Texture {
        &self.texture
    }

    fn bgra8_layout(&self) -> Result<(usize, usize, usize), BackendError> {
        if self.descriptor.format != TextureFormat::Bgra8Unorm {
            return Err(BackendError::new(
                "CPU pixel upload/readback currently supports BGRA8 textures only",
            ));
        }
        if self.descriptor.array_length != 1 {
            return Err(BackendError::new(
                "CPU pixel upload/readback currently supports non-array 2D textures only",
            ));
        }

        let width = usize::try_from(self.descriptor.width)
            .map_err(|_| BackendError::new("texture width does not fit in memory address space"))?;
        let height = usize::try_from(self.descriptor.height)
            .map_err(|_| BackendError::new("texture height does not fit in memory address space"))?;
        let bytes_per_row = width
            .checked_mul(4)
            .ok_or_else(|| BackendError::new("BGRA8 row size overflow"))?;
        let byte_count = bytes_per_row
            .checked_mul(height)
            .ok_or_else(|| BackendError::new("BGRA8 pixel buffer size overflow"))?;

        if byte_count > MAX_DIAGNOSTIC_READBACK_BYTES {
            return Err(BackendError::new(format!(
                "BGRA8 CPU pixel transfer exceeds the {} MiB diagnostic limit",
                MAX_DIAGNOSTIC_READBACK_BYTES / (1024 * 1024)
            )));
        }

        Ok((width, bytes_per_row, byte_count))
    }

    /// Uploads tightly packed row-major BGRA8 pixels into mip level zero.
    ///
    /// The texture is created in shared storage mode. The input length must
    /// exactly match width * height * 4 bytes.
    pub fn upload_bgra8_pixels(&self, pixels: &[u8]) -> Result<(), BackendError> {
        let (width, bytes_per_row, byte_count) = self.bgra8_layout()?;
        if pixels.len() != byte_count {
            return Err(BackendError::new(format!(
                "BGRA8 upload expected {byte_count} bytes, received {}",
                pixels.len()
            )));
        }

        let region = metal::MTLRegion::new_2d(
            0,
            0,
            width as u64,
            self.descriptor.height as u64,
        );
        self.texture.replace_region(
            region,
            0,
            pixels.as_ptr() as *const _,
            bytes_per_row as u64,
        );
        Ok(())
    }

    /// Reads tightly packed row-major BGRA8 pixels from mip level zero.
    ///
    /// Any GPU work that writes this texture must have completed before calling
    /// this method. The triangle readback helper waits for its command buffer.
    /// Reads BGRA8 pixels into caller-owned storage without an implicit Vec allocation.
    pub fn read_bgra8_pixels_into(&self, pixels: &mut [u8]) -> Result<(), BackendError> {
        let (width, bytes_per_row, byte_count) = self.bgra8_layout()?;
        if pixels.len() != byte_count {
            return Err(BackendError::new(format!(
                "BGRA8 readback expected {byte_count} bytes, received {}",
                pixels.len()
            )));
        }
        let region = metal::MTLRegion::new_2d(0, 0, width as u64, self.descriptor.height as u64);
        self.texture.get_bytes(pixels.as_mut_ptr() as *mut _, bytes_per_row as u64, region, 0);
        Ok(())
    }

    /// Convenience wrapper; budget-sensitive callers should use read_bgra8_pixels_into.
    pub fn read_bgra8_pixels(&self) -> Result<Vec<u8>, BackendError> {
        let (_, _, byte_count) = self.bgra8_layout()?;
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(byte_count).map_err(|_| {
            BackendError::new(format!("could not allocate {byte_count} bytes for BGRA8 readback"))
        })?;
        pixels.resize(byte_count, 0);
        self.read_bgra8_pixels_into(&mut pixels)?;
        Ok(pixels)
    }
}

fn metal_pixel_format(format: TextureFormat) -> Result<MTLPixelFormat, BackendError> {
    match format {
        TextureFormat::R8Unorm => Ok(MTLPixelFormat::R8Unorm),
        TextureFormat::Rg8Unorm => Ok(MTLPixelFormat::RG8Unorm),
        TextureFormat::Rgba8Unorm => Ok(MTLPixelFormat::RGBA8Unorm),
        TextureFormat::Bgra8Unorm => Ok(MTLPixelFormat::BGRA8Unorm),
        TextureFormat::R16Float => Ok(MTLPixelFormat::R16Float),
        TextureFormat::Rg16Float => Ok(MTLPixelFormat::RG16Float),
        TextureFormat::Rgba16Float => Ok(MTLPixelFormat::RGBA16Float),
        TextureFormat::R32Float => Ok(MTLPixelFormat::R32Float),
        TextureFormat::Rg32Float => Ok(MTLPixelFormat::RG32Float),
        TextureFormat::Rgba32Float => Ok(MTLPixelFormat::RGBA32Float),
    }
}

fn metal_texture_usage(usage: TextureUsage) -> MTLTextureUsage {
    match usage {
        TextureUsage::Sampled => MTLTextureUsage::ShaderRead,
        TextureUsage::RenderTarget => MTLTextureUsage::RenderTarget,
        TextureUsage::Storage => MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite,
    }
}

impl GraphicsBackend for MetalBackend {
    type Buffer = MetalBuffer;
    type Texture = MetalTexture;

    fn create_buffer(&self, descriptor: BufferDescriptor) -> Result<Self::Buffer, BackendError> {
        let options = MTLResourceOptions::StorageModeShared;
        let buffer = self.device.new_buffer(descriptor.length as u64, options);
        Ok(MetalBuffer {
            buffer,
            usage: descriptor.usage,
        })
    }

    fn create_texture(&self, descriptor: TextureDescriptor) -> Result<Self::Texture, BackendError> {
        descriptor
            .estimated_size_bytes()
            .map_err(|error| BackendError::new(error.to_string()))?;
        let pixel_format = metal_pixel_format(descriptor.format)?;
        let metal_descriptor = MetalTextureDescriptor::new();
        metal_descriptor.set_texture_type(if descriptor.array_length > 1 {
            MTLTextureType::D2Array
        } else {
            MTLTextureType::D2
        });
        metal_descriptor.set_width(u64::from(descriptor.width));
        metal_descriptor.set_height(u64::from(descriptor.height));
        metal_descriptor.set_depth(1);
        metal_descriptor.set_array_length(u64::from(descriptor.array_length));
        metal_descriptor.set_mipmap_level_count(u64::from(descriptor.mip_levels));
        metal_descriptor.set_pixel_format(pixel_format);
        metal_descriptor.set_usage(metal_texture_usage(descriptor.usage));
        // The iPhone/A-series target uses an Apple GPU. Shared storage enables
        // the diagnostic CPU upload/readback path.
        metal_descriptor.set_storage_mode(MTLStorageMode::Shared);

        let texture = self.device.new_texture(&metal_descriptor);
        Ok(MetalTexture {
            texture,
            descriptor,
        })
    }
}


#[cfg(all(test, target_os = "ios"))]
mod device_tests {
    use super::*;

    #[test]
    fn triangle_render_readback_changes_center_pixel() {
        let backend = MetalBackend::new().expect("Metal device should be available");
        let result = backend
            .validate_test_triangle(128, 128)
            .expect("offscreen triangle should render and read back");

        assert_ne!(
            result.clear_pixel_bgra8,
            result.center_pixel_bgra8,
            "center pixel should contain triangle output, not the clear color"
        );
    }

    #[test]
    fn bgra8_upload_round_trip_preserves_every_byte() {
        let backend = MetalBackend::new().expect("Metal device should be available");
        let descriptor = TextureDescriptor {
            width: 16,
            height: 8,
            mip_levels: 1,
            array_length: 1,
            format: TextureFormat::Bgra8Unorm,
            usage: TextureUsage::Sampled,
        };
        let texture = backend
            .create_texture(descriptor)
            .expect("BGRA8 texture allocation should succeed");

        let expected: Vec<u8> = (0..(16 * 8 * 4))
            .map(|index| ((index * 37 + 11) % 256) as u8)
            .collect();

        texture
            .upload_bgra8_pixels(&expected)
            .expect("BGRA8 upload should succeed");
        let actual = texture
            .read_bgra8_pixels()
            .expect("BGRA8 readback should succeed");

        assert_eq!(actual, expected);
    }

    #[test]
    fn triangle_validation_reserves_and_releases_shared_runtime_budget() {
        let backend = MetalBackend::new().expect("Metal device should be available");
        let budget = MemoryBudget::new(32 * 32 * 4);
        let result = backend
            .validate_test_triangle_with_budget(32, 32, &budget)
            .expect("triangle target should fit the shared memory budget");

        assert_ne!(result.clear_pixel_bgra8, result.center_pixel_bgra8);
        assert_eq!(budget.used_bytes(), 0, "temporary render target reservation must be released");
        assert_eq!(budget.peak_bytes(), 32 * 32 * 4);
    }
}
