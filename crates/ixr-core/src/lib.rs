//! IXR runtime lifecycle primitives.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeState { Created, Ready, Running, Stopped }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeStatus { pub state: RuntimeState }

impl RuntimeStatus {
    pub const fn new() -> Self { Self { state: RuntimeState::Created } }
    pub fn transition(&mut self, next: RuntimeState) { self.state = next; }
}

impl Default for RuntimeStatus { fn default() -> Self { Self::new() } }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lifecycle_transition_is_stored() {
        let mut status = RuntimeStatus::new();
        status.transition(RuntimeState::Ready);
        assert_eq!(status.state, RuntimeState::Ready);
    }
}
