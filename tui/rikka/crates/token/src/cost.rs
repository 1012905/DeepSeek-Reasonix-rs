/// Fixed-point accumulator; all costs are milli-tokens.
#[derive(Debug, Default)]
pub(crate) struct Cost {
    milli: u64,
}

impl Cost {
    pub(crate) fn add(&mut self, milli: u64) {
        self.milli = self.milli.saturating_add(milli);
    }

    pub(crate) fn milli(&self) -> u64 {
        self.milli
    }

    pub(crate) fn finish(self, empty: bool) -> u64 {
        if empty {
            return 0;
        }
        ((self.milli.saturating_add(500)) / 1000).max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::Cost;

    #[test]
    fn saturates_instead_of_overflowing() {
        let mut cost = Cost::default();
        cost.add(u64::MAX);
        cost.add(1000);
        assert_eq!(cost.milli(), u64::MAX);
        assert_eq!(cost.finish(false), u64::MAX / 1000);
        assert_eq!(Cost::default().finish(true), 0);
        assert_eq!(Cost::default().finish(false), 1);
    }
}
