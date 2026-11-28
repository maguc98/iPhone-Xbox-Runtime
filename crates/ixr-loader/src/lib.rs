//! Loader validation primitives.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidationStatus { Unchecked, Valid, Invalid }
