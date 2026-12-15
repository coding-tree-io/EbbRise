//! What the break window shows: its fixed words, set when the break starts, and the countdown
//! and ring, refreshed once a second from [`BreakTime`].

use breaks::BreakTime;
use i18n::Translator;
use ideas::BreakIdea;

use super::{Core, Effect, Environment, SkipReason};

/// The ring's geometry in the window's path coordinates (`ui/break_window.slint`).
const RING_CENTRE: f64 = 118.0;
const RING_RADIUS: f64 = 108.0;

/// The words of a starting break.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BreakScreen {
    /// "Mini break" or "Long break", in the user's language.
    pub kind: String,
    pub headline: String,
    /// The idea's text under its title; empty when the idea has only a text.
    pub detail: String,
    /// The study behind the idea; empty for the user's own ideas.
    pub source: String,
    pub postpone: String,
    pub skip: String,
    pub finish: String,
}

/// A button in the break window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BreakButton {
    Postpone,
    /// Skip, with the reason the user chose; `None` from the `skip` command.
    Skip(Option<SkipReason>),
    Finish,
}

impl BreakScreen {
    /// An idea with a title shows it as the headline and its text under it.
    pub(super) fn new(words: &Translator, long: bool, idea: BreakIdea) -> Self {
        let (headline, detail) = if idea.title.is_empty() {
            (idea.text, String::new())
        } else {
            (idea.title, idea.text)
        };
        let kind = if long {
            "main.toLongBreak"
        } else {
            "main.toMiniBreak"
        };
        Self {
            kind: words.text(kind),
            headline,
            detail,
            source: idea.source,
            postpone: words.text("break.postpone"),
            skip: words.text("break.skip"),
            finish: words.text("break.finish"),
        }
    }
}

/// The number in the ring and the break length under it: "7" and "20 seconds",
/// or "3:12" and "5 minutes" once the break is a minute or longer. While use of the PC holds
/// the countdown, the caption says so.
pub fn countdown(words: &Translator, time: &BreakTime) -> (String, String) {
    let left = (time.remaining + 999) / 1000;
    let length = time.length / 1000;
    let number = if length >= 60 {
        format!("{}:{:02}", left / 60, left % 60)
    } else {
        left.to_string()
    };
    let caption = if time.activity_paused {
        "paused, step away".to_owned()
    } else if length >= 60 && length % 60 == 0 {
        words.count("utils.minutes", (length / 60) as u64)
    } else {
        words.count("utils.seconds", length as u64)
    };
    (number, caption)
}

/// The idea stays hidden this long, so it never shows to a user who postpones or skips
/// as soon as the break appears.
const IDEA_DELAY_MS: i64 = 4_000;

/// Whether the break shows its idea yet: after [`IDEA_DELAY_MS`], or a quarter of a shorter
/// break. The ticks come once a second, so half a second early counts as due.
pub fn idea_shown(time: &BreakTime) -> bool {
    let passed = time.length - time.remaining;
    passed + 500 >= IDEA_DELAY_MS.min(time.length / 4)
}

/// SVG path commands for the ring's arc: clockwise from the top, as long as the time left.
pub fn ring_commands(time: &BreakTime) -> String {
    if time.length <= 0 || time.remaining <= 0 {
        return String::new();
    }
    let share = (time.remaining as f64 / time.length as f64).min(1.0);
    let (c, r) = (RING_CENTRE, RING_RADIUS);
    let top = c - r;
    if share > 0.9999 {
        // One arc cannot end where it starts, so a full ring is two halves.
        let bottom = c + r;
        return format!("M {c} {top} A {r} {r} 0 1 1 {c} {bottom} A {r} {r} 0 1 1 {c} {top}");
    }
    let angle = share * std::f64::consts::TAU;
    let x = c + r * angle.sin();
    let y = c - r * angle.cos();
    let large = u8::from(share > 0.5);
    format!("M {c} {top} A {r} {r} 0 {large} 1 {x:.1} {y:.1}")
}

impl Core {
    /// The words of a starting break; a mandatory Long break says so.
    pub(super) fn break_screen(&self, long: bool, idea: BreakIdea) -> BreakScreen {
        let mut screen = BreakScreen::new(&self.words, long, idea);
        if long && self.planner.mandatory() {
            // Also the window title, which keeps the window in front. English only.
            screen.kind = "Mandatory break".to_owned();
        }
        screen
    }

    /// The running break for the break window; `None` outside a break.
    pub fn break_time(&self, now: i64) -> Option<BreakTime> {
        self.planner.break_time(now)
    }

    /// Holds or resumes the running countdown based on time since input, in ms.
    pub fn watch_break_activity(&mut self, now: i64, idle: i64) -> bool {
        self.planner.break_activity(now, idle)
    }

    /// A break window button. Skip ends the break without its end sound, as upstream.
    pub fn on_break_button(
        &mut self,
        button: BreakButton,
        now: i64,
        os: &impl Environment,
    ) -> Vec<Effect> {
        let Some(time) = self.planner.break_time(now) else {
            return Vec::new();
        };
        let offered = match button {
            BreakButton::Postpone => time.may_postpone,
            BreakButton::Skip(_) => time.may_skip,
            BreakButton::Finish => time.awaiting_finish,
        };
        if !offered {
            return Vec::new();
        }
        if button == BreakButton::Postpone {
            self.usage.stats.postponed(time.long);
            self.planner.postpone(now);
            let mut effects = vec![Effect::CloseBreak];
            if std::mem::take(&mut self.media_paused) {
                effects.push(Effect::ResumeMedia);
            }
            return effects;
        }
        if let BreakButton::Skip(reason) = button {
            self.record_skip(time.long, reason, os.wall_ms());
        }
        match self.planner.finish_break(now) {
            Some(event) => self.carry_out(event, button == BreakButton::Finish),
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(remaining: i64, length: i64) -> BreakTime {
        BreakTime {
            long: false,
            remaining,
            activity_paused: false,
            length,
            may_postpone: false,
            may_skip: true,
            awaiting_finish: false,
            mandatory: false,
        }
    }

    #[test]
    fn countdown_shows_seconds_for_short_breaks_and_minutes_for_long_ones() {
        let words = Translator::new("en");
        assert_eq!(
            countdown(&words, &time(6_200, 20_000)),
            ("7".into(), "20 seconds".into())
        );
        assert_eq!(
            countdown(&words, &time(192_000, 300_000)),
            ("3:12".into(), "5 minutes".into())
        );
        assert_eq!(countdown(&words, &time(0, 90_000)).1, "90 seconds");
        let held = BreakTime {
            activity_paused: true,
            ..time(6_200, 20_000)
        };
        assert_eq!(
            countdown(&words, &held),
            ("7".into(), "paused, step away".into())
        );
    }

    #[test]
    fn ring_follows_the_time_left_clockwise_from_the_top() {
        assert_eq!(
            ring_commands(&time(5_000, 20_000)),
            "M 118 10 A 108 108 0 0 1 226.0 118.0"
        );
        assert_eq!(
            ring_commands(&time(15_000, 20_000)),
            "M 118 10 A 108 108 0 1 1 10.0 118.0"
        );
        assert!(ring_commands(&time(20_000, 20_000)).contains("118 226 A"));
        assert_eq!(ring_commands(&time(0, 20_000)), "");
    }

    #[test]
    fn idea_shows_after_four_seconds_or_a_quarter_of_a_short_break() {
        assert!(!idea_shown(&time(17_000, 20_000)));
        assert!(idea_shown(&time(16_000, 20_000)));
        assert!(!idea_shown(&time(5_000, 5_000)));
        assert!(idea_shown(&time(4_000, 5_000)));
    }

    #[test]
    fn long_ideas_split_into_headline_and_detail() {
        let words = Translator::new("en");
        let idea = |title: &str, text: &str| BreakIdea {
            title: title.into(),
            text: text.into(),
            source: "Dunstan et al., 2012".into(),
        };
        let long = BreakScreen::new(&words, true, idea("Walk", "Stand up and walk."));
        assert_eq!(
            (long.kind.as_str(), long.headline.as_str()),
            ("Long break", "Walk")
        );
        assert_eq!(long.detail, "Stand up and walk.");
        assert_eq!(long.source, "Dunstan et al., 2012");
        let mini = BreakScreen::new(&words, false, idea("", "Look far away."));
        assert_eq!(
            (mini.headline.as_str(), mini.detail.as_str()),
            ("Look far away.", "")
        );
        assert_eq!(mini.skip, "Skip this break");
    }
}
