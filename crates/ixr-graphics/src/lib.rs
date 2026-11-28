//! Graphics device and renderer state primitives.

pub mod resources;
pub use resources::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RendererState {
    Uninitialized,
    Ready,
    Lost,
}
