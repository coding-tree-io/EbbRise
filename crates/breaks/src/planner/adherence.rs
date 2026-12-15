//! Break adherence (ADR 0003): no break starts while the user is away, a mandatory Long break
//! cannot be postponed or skipped, and the warning before a Long break can postpone it.

use super::{BreaksPlanner, Event};

impl BreaksPlanner {
    /// The user is away, so no break starts ([`Self::presence`]).
    pub fn absent(&self) -> bool {
        self.absent
    }

    /// The next or running Long break may not be postponed or skipped.
    pub fn mandatory(&self) -> bool {
        self.mandatory
    }

    /// Makes Long breaks mandatory while the skip budget is used up.
    pub fn set_mandatory(&mut self, mandatory: bool) {
        self.mandatory = mandatory;
    }

    /// Applies whether the user is away ([`crate::is_away`]). No break starts while they are
    /// away; when they come back, a new cycle starts, as their time away was a break.
    pub fn presence(&mut self, now: i64, away: bool) {
        if away == self.absent {
            return;
        }
        self.absent = away;
        if self.paused || self.in_break() {
            return;
        }
        if away {
            self.deadline = None;
        } else if !self.dnd() && !self.exclusion && !self.away {
            self.reset(now);
        }
    }

    /// Moves a Long break that is about to start, during its warning, `long_break_postpone_time`
    /// later; returns whether it was allowed. The same limit applies as for a running break, and
    /// a mandatory break cannot move.
    pub fn postpone_upcoming(&mut self, now: i64) -> bool {
        if !self.can_postpone_upcoming(now) {
            return false;
        }
        self.postpones += 1;
        self.delay = self.settings.long_break_postpone_time;
        self.deadline = Some(now + self.delay);
        self.add_notification();
        true
    }

    /// [`Self::postpone_upcoming`] would succeed.
    pub fn can_postpone_upcoming(&self, now: i64) -> bool {
        let s = &self.settings;
        let warned = self.next == Event::StartLongBreak
            && self
                .deadline()
                .is_some_and(|at| at - now <= s.long_break_notification_interval);
        warned
            && !self.mandatory
            && s.long_break_postpone
            && self.postpones < s.long_break_postpones_limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;

    fn long_only() -> Settings {
        Settings::from_json(
            r#"{"miniBreak":false,"longBreakEvery":2700000,"longBreakDuration":180000,
            "longBreakNotificationInterval":30000,"longBreakPostpone":true,
            "longBreakPostponeTime":300000,"longBreakPostponesLimit":1}"#,
        )
        .unwrap()
    }

    #[test]
    fn no_break_starts_while_away_and_a_new_cycle_starts_on_return() {
        let mut planner = BreaksPlanner::new(long_only(), 0);
        assert_eq!(
            planner.deadline(),
            Some(2_670_000),
            "the warning comes first"
        );
        planner.presence(1_000_000, true);
        assert_eq!(planner.deadline(), None);
        assert!(planner.advance(2_700_000).is_empty());
        planner.presence(4_000_000, false);
        assert_eq!(planner.deadline(), Some(4_000_000 + 2_670_000));
    }

    #[test]
    fn a_wait_that_starts_while_away_holds_and_a_running_break_continues() {
        let mut planner = BreaksPlanner::new(long_only(), 0);
        planner.advance(2_670_000);
        planner.advance(2_700_000);
        assert!(planner.in_break());
        planner.presence(2_710_000, true);
        assert_eq!(planner.advance(2_880_000), vec![Event::FinishLongBreak]);
        assert_eq!(planner.deadline(), None, "the next wait holds");
        planner.pause(3_000_000, BreaksPlanner::INDEFINITELY);
        planner.resume(3_100_000);
        assert_eq!(planner.deadline(), None, "resume while away still holds");
    }

    #[test]
    fn a_mandatory_long_break_cannot_be_postponed_or_skipped() {
        let mut planner = BreaksPlanner::new(long_only(), 0);
        planner.set_mandatory(true);
        planner.advance(2_670_000);
        assert!(!planner.postpone_upcoming(2_680_000));
        planner.advance(2_700_000);
        let time = planner.break_time(2_701_000).unwrap();
        assert!(time.mandatory && !time.may_postpone && !time.may_skip);
        assert!(!planner.postpone(2_701_000));
    }

    #[test]
    fn the_warning_can_postpone_the_coming_long_break_within_the_limit() {
        let mut planner = BreaksPlanner::new(long_only(), 0);
        assert!(!planner.postpone_upcoming(1_000_000), "not during the wait");
        assert_eq!(
            planner.advance(2_670_000),
            vec![Event::LongBreakNotification]
        );
        assert!(planner.postpone_upcoming(2_680_000));
        assert_eq!(planner.next(), &Event::LongBreakNotification);
        assert_eq!(planner.deadline(), Some(2_680_000 + 270_000));
        planner.advance(2_950_000);
        assert!(!planner.postpone_upcoming(2_960_000), "the limit is used");
        planner.advance(2_980_000);
        let time = planner.break_time(2_981_000).unwrap();
        assert!(!time.may_postpone && time.may_skip);
    }
}
