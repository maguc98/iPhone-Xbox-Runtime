//! Graphics device and renderer state primitives.

pub mod resources;
pub use resources::*;

#[cfg(target_os = "ios")]
pub mod metal_backend;

#[cfg(target_os = "ios")]
pub use metal_backend::{
    MetalBackend, MetalBuffer, MetalTexture, MetalTextureReadback, MetalTriangleValidation,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RendererState {
    Uninitialized,
    Ready,
    Lost,
}
