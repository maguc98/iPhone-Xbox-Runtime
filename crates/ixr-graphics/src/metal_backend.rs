//! Native Apple Metal backend and offscreen rendering smoke test (iOS).
//!
//! This backend allocates Metal buffers and textures. Its diagnostic renderer
//! compiles a small self-authored MSL shader and draws into an offscreen texture.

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
    /// The caller owns the returned texture and can use its native handle for
    /// later presentation or readback work.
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
