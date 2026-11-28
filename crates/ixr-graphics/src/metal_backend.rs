//! Native Apple Metal allocation backend (iOS).
//!
//! This backend allocates Metal buffers and 2D textures. It does not yet expose
//! command submission, render pipelines, shader translation, or drawable output.

use metal::{
    Device, MTLResourceOptions, MTLTextureType, MTLTextureUsage, MTLPixelFormat,
    TextureDescriptor as MetalTextureDescriptor,
};

use crate::{
    BackendError, BufferDescriptor, BufferUsage, GraphicsBackend, TextureDescriptor,
    TextureFormat, TextureUsage,
};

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
    /// This is a minimal command-submission smoke test, not rendering.
    pub fn submit_empty_command_buffer(&self) {
        let command_buffer = self.command_queue.new_command_buffer();
        command_buffer.commit();
        command_buffer.wait_until_completed();
    }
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

        let texture = self.device.new_texture(&metal_descriptor);
        Ok(MetalTexture {
            texture,
            descriptor,
        })
    }
}
