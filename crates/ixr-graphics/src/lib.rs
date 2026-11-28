//! Renderer state primitives.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RendererState { Uninitialized, Ready, Lost }
