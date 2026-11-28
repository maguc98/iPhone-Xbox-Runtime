//! Memory-budget checks used by the runtime.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryBudget { pub limit_bytes: usize }

impl MemoryBudget {
    pub const fn new(limit_bytes: usize) -> Self { Self { limit_bytes } }
    pub fn allows(&self, current_bytes: usize, additional_bytes: usize) -> bool {
        current_bytes.checked_add(additional_bytes).is_some_and(|total| total <= self.limit_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_budget_overflow_and_excess() {
        let budget = MemoryBudget::new(100);
        assert!(budget.allows(40, 60));
        assert!(!budget.allows(40, 61));
        assert!(!budget.allows(usize::MAX, 1));
    }
}
