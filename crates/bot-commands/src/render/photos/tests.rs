use super::*;

impl Photos {
    pub(in super::super) const fn with_budget(mut self, budget: Duration) -> Self {
        self.budget = budget;
        self
    }
}
