//! Break adherence (ADR 0003): whether the user is present, the outcome of each Long break,
//! the skip budget, and the notice before a mandatory break.

use breaks::{DOZING_MS, Event, SkipBudget, WATCHING_MS, is_away, watching_matters};

use super::scheduling::AWAY_CHECK_MS;
use super::statistics::{LongOutcome, SkipReason};
use super::{Core, Effect, Environment, Toast, ToastButton, Wake};

/// What a Long break window shows about the skip budget (ADR 0003, decisions 6 and 7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BudgetView {
    /// The Long breaks before this one, oldest first: 0 taken, 1 skipped.
    pub recent: Vec<i32>,
    /// Such as "Last 6 breaks: 4 taken, 1 skipped · 1 skip left".
    pub label: String,
    /// The next Skip uses the last allowed skip.
    pub last_skip: bool,
    /// This break offers no Postpone and no Skip.
    pub mandatory: bool,
    /// When the skips ran out, and the one way out.
    pub mandatory_text: String,
}

/// Outcomes kept from earlier days: more than any budget window needs.
const EARLIER_KEPT: usize = 64;
/// A mandatory break is announced this long before it starts.
const MANDATORY_NOTICE_MS: i64 = 10 * 60_000;
/// How often to look at media while the user may be watching.
const WATCHING_CHECK_MS: i64 = 30_000;
/// A new due time this far from the announced one gets its own notice.
const NOTICE_MOVED_MS: i64 = 60_000;

impl Core {
    /// Continues the skip budget from the Long break outcomes of earlier days, oldest first.
    pub fn restore_long_breaks(&mut self, earlier: &[LongOutcome]) {
        let start = earlier.len().saturating_sub(EARLIER_KEPT);
        self.earlier_long = earlier[start..].to_vec();
        self.sync_mandatory();
    }

    fn long_history(&self) -> impl Iterator<Item = LongOutcome> + '_ {
        let today = &self.usage.stats.today().long_breaks;
        self.earlier_long.iter().chain(today).copied()
    }

    /// The skip budget for the next or running Long break.
    pub fn skip_budget(&self) -> SkipBudget {
        let skipped = self.long_history().map(|o| o == LongOutcome::Skipped);
        SkipBudget::new(self.settings().long_break_every, skipped)
    }

    /// The outcomes of the latest `count` Long breaks, oldest first.
    fn recent_long_breaks(&self, count: usize) -> Vec<LongOutcome> {
        let all: Vec<_> = self.long_history().collect();
        all[all.len().saturating_sub(count)..].to_vec()
    }

    /// Adds a Long break outcome; the skip budget may make the next break mandatory.
    pub(super) fn record_long_outcome(&mut self, outcome: LongOutcome, reason: Option<SkipReason>) {
        self.usage.stats.long_outcome(outcome);
        if let Some(reason) = reason {
            self.usage.stats.skip_reason(reason);
        }
        self.sync_mandatory();
    }

    /// A skip from the break window or the `skip` command at `wall_ms`; a Long break also uses
    /// budget.
    pub(super) fn record_skip(&mut self, long: bool, reason: Option<SkipReason>, wall_ms: i64) {
        if long {
            self.record_long_outcome(LongOutcome::Skipped, reason);
            if self.planner.mandatory() && self.mandatory_since.is_none() {
                self.mandatory_since = Some(wall_ms);
            }
        } else if let Some(reason) = reason {
            self.usage.stats.skip_reason(reason);
        }
    }

    /// The session locks or unlocks: a locked user is away. Lock also pauses breaks when
    /// `pause_for_suspend_or_lock` is on.
    pub(super) fn lock(&mut self, locked: bool, now: i64, idle: i64, os: &impl Environment) {
        self.locked = locked;
        if locked {
            self.planner.suspend(now);
        } else {
            self.planner.wake(now);
            self.recheck_morning_pause(now, os);
        }
        self.check_presence(now, idle, os);
    }

    /// At a new day, the ended day's outcomes join the earlier ones.
    pub(super) fn carry_long_breaks(&mut self) {
        let ended = self.usage.stats.today().long_breaks.clone();
        self.earlier_long.extend(ended);
        let start = self.earlier_long.len().saturating_sub(EARLIER_KEPT);
        self.earlier_long.drain(..start);
    }

    pub(super) fn sync_mandatory(&mut self) {
        let mandatory = self.settings().long_break && self.skip_budget().mandatory();
        self.planner.set_mandatory(mandatory);
        if !mandatory {
            self.mandatory_since = None;
        }
    }

    /// What a Long break window shows about the budget; `None` outside a Long break.
    pub fn budget_view(&self, now: i64, os: &impl Environment) -> Option<BudgetView> {
        if !self.planner.break_time(now)?.long {
            return None;
        }
        let budget = self.skip_budget();
        let recent = self.recent_long_breaks(budget.window - 1);
        let skipped = recent
            .iter()
            .filter(|o| **o == LongOutcome::Skipped)
            .count();
        let left = match budget.left {
            0 => {
                // A skip comes back once the oldest skip in the window drops out of it: after
                // the breaks that fill the window's free places, then one per earlier break.
                let oldest = recent.iter().position(|o| *o == LongOutcome::Skipped);
                let s = self.settings();
                let cycle = s.long_break_every + s.long_break_duration;
                let free = budget.window - 1 - recent.len();
                let breaks = (free + oldest.unwrap_or(0) + 1) as i64;
                format!(
                    "no skips left until {}",
                    os.clock(os.wall_ms() + breaks * cycle)
                )
            }
            1 => "1 skip left".to_owned(),
            n => format!("{n} skips left"),
        };
        let announced = match self.mandatory_since {
            Some(at) => format!("Announced at {}, when the skips ran out.", os.clock(at)),
            None => "Announced when the skips ran out.".to_owned(),
        };
        Some(BudgetView {
            recent: recent
                .iter()
                .map(|o| i32::from(*o == LongOutcome::Skipped))
                .collect(),
            label: format!(
                "Last {} breaks: {} taken, {skipped} skipped · {left}",
                recent.len() + 1,
                recent.len() - skipped
            ),
            last_skip: budget.left == 1,
            mandatory: self.planner.mandatory(),
            mandatory_text: format!("{announced} Pause from the tray only if you must."),
        })
    }

    /// Holds breaks while the user is away. Media and full screen are read only when they can
    /// change the answer.
    pub(super) fn check_presence(&mut self, now: i64, idle: i64, os: &impl Environment) {
        let watching = watching_matters(idle)
            && (os.media_playing().unwrap_or(false) || os.full_screen_busy().unwrap_or(false));
        self.planner
            .presence(now, is_away(idle, watching, self.locked));
    }

    /// When presence can change next: the return of an away user, the end of dozing, or a
    /// new look at media while the user may be watching.
    pub(super) fn presence_wake(&self, idle: i64) -> Option<Wake> {
        if self.planner.paused() {
            return None;
        }
        let delay = if self.planner.absent() {
            AWAY_CHECK_MS
        } else if watching_matters(idle) {
            WATCHING_CHECK_MS.min(WATCHING_MS - idle + 1)
        } else {
            (DOZING_MS - idle + 1).max(1_000)
        };
        Some(Wake {
            delay,
            tolerance: 1_000,
        })
    }

    /// When the mandatory Long break starts; `None` when the next break is not mandatory or
    /// nothing is planned.
    fn mandatory_due(&self, now: i64) -> Option<i64> {
        let long_next = matches!(
            self.planner.next(),
            Event::StartLongBreak | Event::LongBreakNotification
        );
        let remaining = self.planner.time_to_next_break(now)?;
        // A held wait has no due time: it would move with `now` and repeat the notice.
        (self.planner.mandatory() && long_next && !self.planner.held()).then_some(now + remaining)
    }

    fn mandatory_notice_pending(&self, due: i64) -> bool {
        self.mandatory_notice_for
            .is_none_or(|announced| (announced - due).abs() >= NOTICE_MOVED_MS)
    }

    /// The toast 10 minutes before a mandatory break, once for each due time.
    pub(super) fn check_mandatory_notice(&mut self, now: i64) -> Option<Effect> {
        let due = self.mandatory_due(now)?;
        // Under a minute away, the break is starting (or was started from the tray): no notice.
        if !(60_000..=MANDATORY_NOTICE_MS).contains(&(due - now))
            || !self.mandatory_notice_pending(due)
        {
            return None;
        }
        self.mandatory_notice_for = Some(due);
        Some(Effect::Toast(Toast {
            title: format!(
                "Mandatory Long break in {}",
                self.words.duration(due - now)
            ),
            text: "Your skips are used up. Finish what you are doing: this break has no Skip or Postpone.".to_owned(),
            buttons: Vec::new(),
        }))
    }

    pub(super) fn mandatory_notice_wake(&self, now: i64) -> Option<Wake> {
        let due = self
            .mandatory_due(now)
            .filter(|due| self.mandatory_notice_pending(*due))?;
        Some(Wake {
            delay: (due - now - MANDATORY_NOTICE_MS).max(0),
            tolerance: 1_000,
        })
    }

    /// The warning before a Long break gets "Start now" and, when allowed, "In 5 minutes".
    pub(super) fn with_buttons(&self, event: &Event, mut toast: Toast) -> Toast {
        if *event == Event::LongBreakNotification {
            // The warning just set the deadline to the break's start: asking as of then
            // checks the postpone limit and the mandatory flag.
            let start = self.planner.deadline().unwrap_or_default();
            toast.buttons = self.long_warning_buttons(start);
        }
        toast
    }

    fn long_warning_buttons(&self, now: i64) -> Vec<ToastButton> {
        let mut buttons = vec![ToastButton {
            label: "Start now".to_owned(),
            command: "long",
        }];
        if self.planner.can_postpone_upcoming(now) {
            let minutes = (self.settings().long_break_postpone_time / 60_000).max(1) as u64;
            buttons.push(ToastButton {
                label: format!("In {}", self.words.count("utils.minutes", minutes)),
                command: "postpone",
            });
        }
        buttons
    }
}
