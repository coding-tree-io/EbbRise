//! The skip budget (ADR 0003, decision 7): at most a third of the recent Long breaks may be
//! skipped; the break that would go over it is mandatory.

/// The budget covers the Long breaks of about this much time.
const WINDOW_MS: i64 = 270 * 60_000;
/// The fewest Long breaks the budget covers.
const MIN_WINDOW: usize = 3;

/// The budget for the current or next Long break.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkipBudget {
    /// How many Long breaks the budget covers, the current one included.
    pub window: usize,
    /// Skips allowed in any `window` Long breaks.
    pub allowed: usize,
    /// Skips left for the current break; 0 makes it mandatory.
    pub left: usize,
}

impl SkipBudget {
    /// The budget for Long breaks every `long_break_every` ms, given the outcomes of the
    /// earlier Long breaks, oldest first (`true` for a skip).
    ///
    /// ```
    /// use breaks::SkipBudget;
    /// let budget = SkipBudget::new(45 * 60_000, [false, true, false, false, true]);
    /// assert_eq!((budget.window, budget.allowed, budget.left), (6, 2, 0));
    /// ```
    pub fn new(long_break_every: i64, skipped: impl IntoIterator<Item = bool>) -> Self {
        let every = long_break_every.max(1);
        let window = usize::try_from((WINDOW_MS + every - 1) / every)
            .unwrap_or(MIN_WINDOW)
            .max(MIN_WINDOW);
        let allowed = window - (window * 2).div_ceil(3);
        let skipped: Vec<bool> = skipped.into_iter().collect();
        let earlier = &skipped[skipped.len().saturating_sub(window - 1)..];
        let used = earlier.iter().filter(|skip| **skip).count();
        Self {
            window,
            allowed,
            left: allowed.saturating_sub(used),
        }
    }

    /// The current break may not be skipped or postponed.
    pub fn mandatory(&self) -> bool {
        self.left == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60_000;

    #[test]
    fn two_skips_in_any_six_long_breaks_every_forty_five_minutes() {
        let budget = |history: &[bool]| SkipBudget::new(45 * MINUTE, history.iter().copied());
        assert_eq!(budget(&[]).left, 2);
        assert_eq!(budget(&[true]).left, 1, "last skip");
        assert!(budget(&[true, true]).mandatory());
        // A skip counts until five more Long breaks follow it.
        assert!(budget(&[true, true, false, false, false]).mandatory());
        assert_eq!(budget(&[true, true, false, false, false, false]).left, 1);
    }

    #[test]
    fn the_window_follows_the_long_break_interval() {
        assert_eq!(SkipBudget::new(30 * MINUTE, []).window, 9);
        assert_eq!(SkipBudget::new(30 * MINUTE, []).allowed, 3);
        let rare = SkipBudget::new(4 * 60 * MINUTE, []);
        assert_eq!((rare.window, rare.allowed), (3, 1));
    }
}
