//! The app's behaviour without Windows: signals and menu choices go in with the time,
//! toasts and the next wake-up come out. `main.rs` only connects this to the OS.

mod adherence;
mod announce;
mod break_screen;
mod command;
mod menu;
mod scheduling;
mod settings_form;
mod statistics;
mod status;
mod usage;

pub use announce::{Toast, ToastButton};
use announce::{sound, toast};

use breaks::{BreaksPlanner, Event};
use fastrand::Rng;
use i18n::Translator;
use ideas::{BreakIdea, Ideas};
use platform::Signal;
use settings::Settings;

pub use adherence::BudgetView;
pub use break_screen::{BreakButton, BreakScreen, countdown, idea_shown, ring_commands};
pub use menu::{MenuAction, MenuEntry};
pub use settings_form::{BreakForm, SettingsForm, UsageForm};
pub use statistics::day_range;
pub use statistics::{BreakCounts, DayStatistics, LongOutcome, SkipReason};
pub use usage::DailyLimitScreen;

const FOCUS_ASSIST_UNSUPPORTED: i32 = -1;
/// The sound name that means "play nothing".
pub const SILENCE: &str = "silence";

/// What the app carries out after a signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Toast(Toast),
    /// Play the sound with this name, such as `crystal-glass`, at the settings' volume.
    Sound(String),
    /// Open the break window with these words.
    ShowBreak(BreakScreen),
    /// Close the break window.
    CloseBreak,
    /// Pause media that is playing.
    PauseMedia,
    /// Resume media paused at the start of the break.
    ResumeMedia,
    /// Open the settings window (the `preferences` command).
    OpenSettings,
    /// Open the Statistics window (the `statistics` command).
    OpenStatistics,
    /// Open the daily-limit reminder.
    ShowDailyLimit(DailyLimitScreen),
    /// Close the daily-limit reminder.
    CloseDailyLimit,
}

/// The next timer: fire after `delay` ms; Windows may shift it by `tolerance` ms to batch wake-ups.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wake {
    pub delay: i64,
    pub tolerance: u32,
}

/// What the core asks the OS for only when it needs it.
pub trait Environment {
    /// Executable names of the running processes; `None` when Windows cannot list them.
    fn running_processes(&self) -> Option<Vec<String>>;
    /// Whether a full-screen application or presentation is active; None on failure.
    fn full_screen_busy(&self) -> Option<bool>;
    /// Whether a media session (a video, music) is playing; None on failure.
    fn media_playing(&self) -> Option<bool>;
    /// Milliseconds until the configured morning; `None` when there is no morning time.
    fn until_morning(&self, settings: &Settings) -> Option<i64>;
    /// Today as `YYYY-MM-DD`, where a day starts at 04:00 local time.
    fn day(&self) -> String;
    /// Wall-clock time, ms since the Unix epoch.
    fn wall_ms(&self) -> i64;
    /// A wall-clock time as the local `HH:MM`.
    fn clock(&self, wall_ms: i64) -> String;
    /// Ms until the next day starts at 04:00 local time.
    fn until_day_boundary(&self) -> i64;
}

/// The kind and words of the last break, for the `last` command.
#[derive(Clone, Debug)]
struct LastBreak {
    long: bool,
    idea: BreakIdea,
}

pub struct Core {
    planner: BreaksPlanner,
    words: Translator,
    ideas: Ideas,
    exclusion_checked_at: i64,
    full_screen_check_at: Option<i64>,
    media_paused: bool,
    /// Words that a `mini` or `long` command set for the next break (upstream `nextIdea`).
    next_idea: Option<command::IdeaOverride>,
    last_break: Option<LastBreak>,
    morning_target: Option<i64>,
    usage: usage::Usage,
    /// Long break outcomes of earlier days, for the skip budget.
    earlier_long: Vec<LongOutcome>,
    /// The session is locked, so the user is away.
    locked: bool,
    /// When the skip budget ran out, wall-clock ms; `None` when not known, as after a restart.
    mandatory_since: Option<i64>,
    /// The due time of the mandatory break that the last notice announced.
    mandatory_notice_for: Option<i64>,
}

impl Core {
    /// `focus_assist` is the value at start, `None` when Windows cannot report it.
    pub fn new(settings: Settings, now: i64, focus_assist: Option<i32>) -> Self {
        let words = Translator::new(&settings.language);
        let ideas = Ideas::load(&settings, Rng::new());
        let usage = usage::Usage::new(settings.daily_limit_time, now);
        let mut planner = BreaksPlanner::new(settings, now);
        planner.focus_assist(now, focus_assist.unwrap_or(FOCUS_ASSIST_UNSUPPORTED));
        Self {
            planner,
            words,
            ideas,
            exclusion_checked_at: now,
            full_screen_check_at: None,
            media_paused: false,
            next_idea: None,
            last_break: None,
            morning_target: None,
            usage,
            earlier_long: Vec::new(),
            locked: false,
            mandatory_since: None,
            mandatory_notice_for: None,
        }
    }

    pub fn settings(&self) -> &Settings {
        self.planner.settings()
    }

    /// The texts in the user's language.
    pub fn words(&self) -> &Translator {
        &self.words
    }

    /// `now` is awake time and `idle` is time since the last input, both in ms.
    pub fn on_signal(
        &mut self,
        signal: Signal,
        now: i64,
        idle: i64,
        os: &impl Environment,
    ) -> Vec<Effect> {
        match signal {
            Signal::Timer => {
                // Input just before the break's end holds it before the end step runs.
                self.planner.break_activity(now, idle);
                let mut effects = self.track_usage(now, idle, os);
                for event in self.planner.idle(now, idle) {
                    effects.extend(self.carry_out(event, true));
                }
                effects.extend(self.check_app_exclusion(now, os));
                self.check_full_screen(now, os);
                self.check_presence(now, idle, os);
                effects.extend(self.run_due_steps(now));
                effects.extend(self.check_mandatory_notice(now));
                effects.extend(self.check_daily_limit(now));
                return effects;
            }
            Signal::Suspend => self.planner.suspend(now),
            Signal::Resume => {
                self.planner.wake(now);
                self.recheck_morning_pause(now, os);
            }
            Signal::Lock | Signal::Unlock => self.lock(signal == Signal::Lock, now, idle, os),
            Signal::SessionEnd => {}
            Signal::FocusAssist(value) => self.planner.focus_assist(now, value),
            Signal::Command(args) => {
                let mut effects = self.on_command(&args, now, os);
                effects.extend(self.interrupted_media());
                return effects;
            }
        }
        self.interrupted_media().into_iter().collect()
    }

    fn interrupted_media(&mut self) -> Option<Effect> {
        (!self.planner.in_break() && std::mem::take(&mut self.media_paused))
            .then_some(Effect::ResumeMedia)
    }

    /// When the next app exclusion check is due; `None` without an active rule or while
    /// paused, as upstream stops its poller. The first check after a pause is due at once.
    fn app_exclusion_check_due(&self) -> Option<i64> {
        let settings = self.settings();
        let active_rule = settings.app_exclusions.iter().any(|rule| rule.active);
        (active_rule && !self.planner.paused())
            .then(|| self.exclusion_checked_at + settings.app_exclusions_check_interval)
    }

    fn check_app_exclusion(&mut self, now: i64, os: &impl Environment) -> Vec<Effect> {
        if !self.app_exclusion_check_due().is_some_and(|due| due <= now) {
            return Vec::new();
        }
        self.exclusion_checked_at = now;
        // A failed list says nothing about the excluded app, so the hold stays as it is.
        let Some(names) = os.running_processes() else {
            return Vec::new();
        };
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let events = self.planner.processes_changed(now, &names);
        // A break that an exclusion ends gets no end sound, as upstream.
        events
            .into_iter()
            .flat_map(|event| self.carry_out(event, false))
            .collect()
    }

    /// `on_time` is false when something other than the break's own time ended it.
    fn carry_out(&mut self, event: Event, on_time: bool) -> Vec<Effect> {
        self.usage.stats.record(&event, on_time);
        if event == Event::FinishLongBreak && on_time {
            self.record_long_outcome(LongOutcome::Taken, None);
        }
        let window = match event {
            Event::StartMiniBreak | Event::StartLongBreak => {
                let long = event == Event::StartLongBreak;
                let idea = self.take_idea(long);
                Some(Effect::ShowBreak(self.break_screen(long, idea)))
            }
            Event::FinishMiniBreak | Event::FinishLongBreak => Some(Effect::CloseBreak),
            // The window stays and offers Finish (BreakTime::awaiting_finish).
            _ => None,
        };
        let sound = sound(self.settings(), &event, on_time).map(Effect::Sound);
        let toast = toast(&self.words, self.settings(), &event)
            .map(|toast| Effect::Toast(self.with_buttons(&event, toast)));
        let media = match event {
            Event::StartMiniBreak | Event::StartLongBreak
                if self.settings().pause_media_during_breaks =>
            {
                self.media_paused = true;
                Some(Effect::PauseMedia)
            }
            Event::FinishMiniBreak | Event::FinishLongBreak
                if std::mem::take(&mut self.media_paused) =>
            {
                Some(Effect::ResumeMedia)
            }
            _ => None,
        };
        toast
            .into_iter()
            .chain(media)
            .chain(window)
            .chain(sound)
            .collect()
    }

    /// The words for a starting break: the `mini` or `long` command's words, else the next idea.
    fn take_idea(&mut self, long: bool) -> BreakIdea {
        let picked = if long {
            self.ideas.next_long()
        } else {
            self.ideas.next_mini()
        };
        let idea = match self.next_idea.take() {
            // The given words replace the whole idea: a built-in finding and source would not
            // match them.
            Some(words) => BreakIdea {
                title: words.title.unwrap_or_default(),
                text: words.text.unwrap_or_default(),
                source: String::new(),
            },
            None => picked,
        };
        self.last_break = Some(LastBreak {
            long,
            idea: idea.clone(),
        });
        idea
    }

    /// Applies settings changed in the settings window; a new language applies to new texts.
    pub fn set_settings(&mut self, settings: Settings, now: i64) {
        if settings.language != self.settings().language {
            self.words = Translator::new(&settings.language);
        }
        if settings.daily_limit_time != self.settings().daily_limit_time {
            self.usage.set_limit(settings.daily_limit_time);
        }
        let active_time_on =
            settings.count_active_time_only && !self.settings().count_active_time_only;
        self.planner.set_settings(settings, now);
        self.sync_mandatory();
        if !self.settings().no_breaks_in_full_screen {
            self.full_screen_check_at = None;
            self.planner.full_screen(now, false);
        }
        if active_time_on {
            self.sync_idle_after_settings(now);
        }
    }

    /// The tray menu for the current state.
    pub fn menu(&self, now: i64) -> Vec<MenuEntry> {
        menu::tray_menu(&self.planner, &self.words, now)
    }

    /// Upstream refuses to quit during a strict-mode break.
    pub fn may_quit(&self) -> bool {
        !menu::in_strict_break(&self.planner)
    }

    /// Tray tooltip and whether to show the paused icon.
    pub fn tray(&self, now: i64) -> (String, bool) {
        let header = self.words.text("main.toolTipHeader");
        let message = status::tray_message(&self.planner, &self.words, now);
        let text = if message.is_empty() {
            header
        } else {
            format!(
                "{header}

{message}"
            )
        };
        (text, self.planner.paused())
    }
}

#[cfg(test)]
mod tests {
    //! Discrete-event simulation: virtual time jumps straight to each wake-up the core asks for,
    //! so hours of app time run in microseconds. Expected times follow upstream breaksPlanner.js.

    use super::scheduling::AWAY_CHECK_MS;
    use super::*;

    const USER_TIMER_MINIMUM_MS: i64 = 10;
    const HOUR_MS: i64 = 3_600_000;

    /// Short demo timings: mini every 30 s (notice 10 s before), 10 s long; long break every third.
    const DEMO: &str = r#""miniBreakInterval":30000,"miniBreakDuration":10000,
        "miniBreakNotificationInterval":10000,"longBreakInterval":2,"longBreakDuration":15000,
        "longBreakNotificationInterval":10000,"naturalBreaks":true,
        "naturalBreaksInactivityResetTime":300000,"monitorDnd":true"#;

    struct Sim {
        core: Core,
        now: i64,
        /// Start of the user's current absence; `None` while they use the PC.
        away_since: Option<i64>,
        /// (time, title) for each toast and each break window.
        log: Vec<(i64, String)>,
        wakes: usize,
        os: FakeOs,
        /// Text of the last toast, or headline and detail of the last break window.
        last_text: String,
        window_open: bool,
        /// (time, sound name) for each sound.
        sounds: Vec<(i64, String)>,
        /// Button labels of the last toast.
        buttons: Vec<String>,
    }

    #[derive(Default)]
    struct FakeOs {
        /// Process names Windows would list now; `None` when Windows refuses the list.
        running: Option<Vec<String>>,
        process_reads: std::cell::Cell<usize>,
        morning: Option<i64>,
        /// The clock has passed into the next day.
        next_day: bool,
        full_screen: bool,
        full_screen_reads: std::cell::Cell<usize>,
        wall_ms: i64,
        boundary_ms: Option<i64>,
        media_playing: bool,
    }

    impl Environment for FakeOs {
        fn full_screen_busy(&self) -> Option<bool> {
            self.full_screen_reads.set(self.full_screen_reads.get() + 1);
            Some(self.full_screen)
        }
        fn media_playing(&self) -> Option<bool> {
            Some(self.media_playing)
        }
        fn running_processes(&self) -> Option<Vec<String>> {
            self.process_reads.set(self.process_reads.get() + 1);
            self.running.clone()
        }

        fn until_morning(&self, _: &Settings) -> Option<i64> {
            self.morning
        }

        fn day(&self) -> String {
            if self.next_day {
                "2026-11-10"
            } else {
                "2026-11-09"
            }
            .to_owned()
        }
        fn wall_ms(&self) -> i64 {
            self.wall_ms
        }
        fn clock(&self, wall_ms: i64) -> String {
            let minutes = wall_ms / 60_000;
            format!("{:02}:{:02}", minutes / 60 % 24, minutes % 60)
        }
        fn until_day_boundary(&self) -> i64 {
            self.boundary_ms.unwrap_or(86_400_000)
        }
    }

    impl Sim {
        fn new(extra_json: &str) -> Self {
            // Later keys win, so a test can override a demo timing.
            let settings = Settings::from_json(&format!("{{{DEMO}{extra_json}}}")).unwrap();
            Self {
                core: Core::new(settings, 0, Some(0)),
                now: 0,
                away_since: None,
                log: Vec::new(),
                wakes: 0,
                os: FakeOs {
                    running: Some(Vec::new()),
                    ..FakeOs::default()
                },
                last_text: String::new(),
                window_open: false,
                sounds: Vec::new(),
                buttons: Vec::new(),
            }
        }

        fn idle(&self) -> i64 {
            self.away_since.map_or(0, |since| self.now - since)
        }

        fn run_until(&mut self, until: i64) {
            while let Some(at) = self
                .core
                .next_wake(self.now, self.idle(), &self.os)
                .map(|wake| self.now + wake.delay.max(USER_TIMER_MINIMUM_MS))
                .filter(|at| *at <= until)
            {
                self.now = at;
                self.wakes += 1;
                self.signal(Signal::Timer);
            }
            self.now = until;
        }

        fn signal(&mut self, signal: Signal) {
            let effects = self.core.on_signal(signal, self.now, self.idle(), &self.os);
            for effect in effects {
                self.record(effect);
            }
        }

        fn record(&mut self, effect: Effect) {
            match effect {
                Effect::Toast(toast) => {
                    self.log.push((self.now, toast.title));
                    self.last_text = toast.text;
                    self.buttons = toast.buttons.into_iter().map(|b| b.label).collect();
                }
                Effect::Sound(name) => self.sounds.push((self.now, name)),
                Effect::ShowBreak(screen) => {
                    self.log.push((self.now, screen.kind));
                    self.last_text = [screen.headline, screen.detail]
                        .into_iter()
                        .filter(|part| !part.is_empty())
                        .collect::<Vec<_>>()
                        .join(": ");
                    self.window_open = true;
                }
                Effect::CloseBreak => self.window_open = false,
                Effect::OpenSettings => self.log.push((self.now, "settings".to_owned())),
                Effect::OpenStatistics => self.log.push((self.now, "statistics".to_owned())),
                Effect::ShowDailyLimit(limit) => self.log.push((self.now, limit.screen.kind)),
                Effect::CloseDailyLimit => self.log.push((self.now, "limit closed".to_owned())),
                Effect::PauseMedia | Effect::ResumeMedia => {}
            }
        }

        fn press(&mut self, button: BreakButton) {
            for effect in self.core.on_break_button(button, self.now, &self.os) {
                self.record(effect);
            }
        }

        fn command(&mut self, args: &[&str]) {
            self.signal(Signal::Command(
                args.iter().map(|arg| arg.to_string()).collect(),
            ));
        }

        fn take_log(&mut self) -> Vec<(i64, String)> {
            std::mem::take(&mut self.log)
        }
    }

    /// The tooltip without its header line.
    fn status(core: &Core, now: i64) -> String {
        let (text, _) = core.tray(now);
        text.split_once(
            "

",
        )
        .map(|(_, message)| message.to_owned())
        .unwrap_or_default()
    }

    fn log(entries: &[(i64, &str)]) -> Vec<(i64, String)> {
        entries
            .iter()
            .map(|(at, title)| (*at, title.to_string()))
            .collect()
    }

    #[test]
    fn full_screen_is_checked_when_due_and_while_held() {
        let mut sim = Sim::new(",\"naturalBreaks\":false");
        sim.os.full_screen = true;
        sim.run_until(19_000);
        assert_eq!(sim.os.full_screen_reads.get(), 0);
        sim.run_until(20_000);
        assert!(sim.take_log().is_empty());
        assert_eq!(sim.os.full_screen_reads.get(), 1);
        sim.run_until(39_000);
        assert!(sim.take_log().is_empty());
        assert_eq!(sim.os.full_screen_reads.get(), 2);
        sim.os.full_screen = false;
        sim.run_until(40_000);
        assert_eq!(sim.os.full_screen_reads.get(), 3);
        assert_eq!(sim.take_log(), log(&[(40_000, "Mini break in 10 seconds")]));
    }

    #[test]
    fn full_screen_can_hold_a_break_after_its_notification_and_can_be_disabled() {
        let mut sim = Sim::new(",\"naturalBreaks\":false");
        sim.run_until(20_000);
        assert_eq!(sim.take_log(), log(&[(20_000, "Mini break in 10 seconds")]));
        sim.os.full_screen = true;
        sim.run_until(30_000);
        assert!(sim.take_log().is_empty());
        sim.os.full_screen = false;
        sim.run_until(40_000);
        assert_eq!(sim.take_log(), log(&[(40_000, "Mini break")]));

        let mut disabled = Sim::new(",\"noBreaksInFullScreen\":false,\"naturalBreaks\":false");
        disabled.os.full_screen = true;
        disabled.run_until(30_000);
        assert_eq!(
            disabled.take_log(),
            log(&[(20_000, "Mini break in 10 seconds"), (30_000, "Mini break")])
        );
        assert_eq!(disabled.os.full_screen_reads.get(), 0);
    }

    #[test]
    fn full_screen_releases_a_long_held_break_on_the_next_check() {
        let mut sim = Sim::new(",\"naturalBreaks\":false,\"miniBreakNotification\":false");
        sim.os.full_screen = true;
        sim.run_until(HOUR_MS * 3);
        assert!(sim.take_log().is_empty());
        sim.os.full_screen = false;
        sim.run_until(HOUR_MS * 3 + 10_000);
        assert_eq!(sim.take_log(), log(&[(HOUR_MS * 3 + 10_000, "Mini break")]));
    }

    #[test]
    fn media_effects_follow_break_lifecycle() {
        let settings = Settings::from_json(r#"{"miniBreakInterval":1000,"miniBreakDuration":1000,"miniBreakNotification":false,"longBreak":false,"naturalBreaks":false,"pauseMediaDuringBreaks":true,"noBreaksInFullScreen":false}"#).unwrap();
        let mut core = Core::new(settings, 0, Some(0));
        let os = FakeOs::default();
        let start = core.on_signal(Signal::Timer, 1000, 0, &os);
        assert!(start.contains(&Effect::PauseMedia));
        let end = core.on_signal(Signal::Timer, 2000, 0, &os);
        assert!(end.contains(&Effect::ResumeMedia));
        assert!(
            !core
                .on_signal(Signal::Timer, 2100, 0, &os)
                .contains(&Effect::ResumeMedia)
        );
    }

    #[test]
    fn media_resumes_after_postpone_skip_and_exclusion() {
        for (button, postpone) in [
            (BreakButton::Postpone, true),
            (BreakButton::Skip(None), false),
        ] {
            let settings = Settings::from_json(&format!(r#"{{"miniBreakInterval":1000,"miniBreakDuration":10000,"miniBreakNotification":false,"longBreak":false,"naturalBreaks":false,"pauseMediaDuringBreaks":true,"miniBreakPostpone":{postpone}}}"#)).unwrap();
            let mut core = Core::new(settings, 0, Some(0));
            let os = FakeOs::default();
            assert!(
                core.on_signal(Signal::Timer, 1000, 0, &os)
                    .contains(&Effect::PauseMedia)
            );
            assert!(
                core.on_break_button(button, 1001, &os)
                    .contains(&Effect::ResumeMedia)
            );
        }
        let settings = Settings::from_json(r#"{"miniBreakInterval":1000,"miniBreakDuration":10000,"miniBreakNotification":false,"longBreak":false,"naturalBreaks":false,"pauseMediaDuringBreaks":true,"appExclusionsCheckInterval":2000,"appExclusions":[{"rule":"pause","active":true,"commands":["meeting"]}]}"#).unwrap();
        let mut core = Core::new(settings, 0, Some(0));
        let mut os = FakeOs::default();
        assert!(
            core.on_signal(Signal::Timer, 1000, 0, &os)
                .contains(&Effect::PauseMedia)
        );
        os.running = Some(vec!["meeting.exe".into()]);
        assert!(
            core.on_signal(Signal::Timer, 2000, 0, &os)
                .contains(&Effect::ResumeMedia)
        );
    }

    #[test]
    fn full_cycle_follows_upstream_timings() {
        let mut sim = Sim::new("");
        assert_eq!(
            status(&sim.core, 0),
            "Next Mini break in about 1 minute
Next Long break in about 2 minutes"
        );
        sim.run_until(130_000);
        assert_eq!(
            sim.take_log(),
            log(&[
                (20_000, "Mini break in 10 seconds"),
                (30_000, "Mini break"),
                (60_000, "Mini break in 10 seconds"),
                (70_000, "Mini break"),
                (100_000, "Long break in 10 seconds"),
                (110_000, "Long break"),
            ])
        );
        // One wake-up per step: no polling while the user works.
        assert_eq!(sim.wakes, 9);
        assert_eq!(
            sim.os.process_reads.get(),
            0,
            "no active exclusion rule, no process list"
        );
    }

    #[test]
    fn pause_for_an_hour_then_breaks_restart() {
        let mut sim = Sim::new("");
        sim.run_until(5_000);
        sim.core
            .on_menu(MenuAction::Pause(HOUR_MS), sim.now, &sim.os);
        assert_eq!(
            status(&sim.core, sim.now),
            "Paused - Resuming in about 1 hour"
        );
        sim.run_until(5_000 + HOUR_MS + 25_000);
        assert_eq!(
            sim.take_log(),
            log(&[
                (5_000 + HOUR_MS, "Resuming breaks"),
                (5_000 + HOUR_MS + 20_000, "Mini break in 10 seconds")
            ])
        );
        // Only the 5-minute idle checks woke the app during the hour.
        assert!(sim.wakes <= 14, "{} wake-ups", sim.wakes);
    }

    #[test]
    fn pause_until_morning_uses_the_given_time_and_falls_back_to_indefinite() {
        let mut sim = Sim::new("");
        sim.os.morning = Some(1_000);
        sim.core.on_menu(MenuAction::PauseUntilMorning, 0, &sim.os);
        sim.run_until(1_000);
        assert!(!sim.core.tray(sim.now).1, "resumed after the morning delay");
        sim.os.morning = None;
        sim.core
            .on_menu(MenuAction::PauseUntilMorning, sim.now, &sim.os);
        assert_eq!(status(&sim.core, sim.now), "Paused Indefinitely");
        sim.core.on_menu(MenuAction::Resume, sim.now, &sim.os);
        assert!(!sim.core.tray(sim.now).1);
    }

    #[test]
    fn natural_break_stops_breaks_and_restarts_them_on_return() {
        let mut sim = Sim::new(r#","miniBreakInterval":600000"#);
        sim.away_since = Some(0);
        sim.run_until(400_000);
        assert_eq!(sim.take_log(), log(&[]));
        assert_eq!(status(&sim.core, sim.now), "", "nothing planned while away");

        sim.away_since = None;
        sim.run_until(400_000 + AWAY_CHECK_MS + 600_000);
        let log = sim.take_log();
        let (at, title) = &log[0];
        assert_eq!(title, "Mini break in 10 seconds");
        let at = *at;
        // The return is seen at the next away check, at most 2 s late.
        assert!(
            (400_000 + 590_000..=400_000 + 590_000 + AWAY_CHECK_MS).contains(&at),
            "{at}"
        );
    }

    #[test]
    fn lock_pauses_when_set_and_unlock_restarts() {
        let mut sim = Sim::new(r#","pauseForSuspendOrLock":true"#);
        sim.run_until(5_000);
        sim.signal(Signal::Lock);
        sim.run_until(100_000);
        assert_eq!(sim.take_log(), log(&[]));
        sim.signal(Signal::Unlock);
        sim.run_until(125_000);
        assert_eq!(
            sim.take_log(),
            log(&[(120_000, "Mini break in 10 seconds")])
        );
    }

    #[test]
    fn sleep_without_pause_keeps_the_remaining_time() {
        let mut sim = Sim::new(r#","pauseForSuspendOrLock":false"#);
        sim.run_until(5_000);
        // The awake clock stands still while the PC sleeps, so resume arrives at the same `now`.
        sim.signal(Signal::Suspend);
        sim.signal(Signal::Resume);
        sim.run_until(25_000);
        assert_eq!(sim.take_log(), log(&[(20_000, "Mini break in 10 seconds")]));
    }

    #[test]
    fn do_not_disturb_holds_breaks_until_it_ends() {
        let mut sim = Sim::new("");
        sim.signal(Signal::FocusAssist(2));
        sim.run_until(50_000);
        assert_eq!(sim.take_log(), log(&[]));
        sim.signal(Signal::FocusAssist(0));
        sim.run_until(75_000);
        assert_eq!(sim.take_log(), log(&[(70_000, "Mini break in 10 seconds")]));
    }

    #[test]
    fn pause_exclusion_holds_breaks_while_its_app_runs() {
        let mut sim =
            Sim::new(r#","appExclusions":[{"rule":"pause","active":true,"commands":["meeting"]}]"#);
        sim.os.running = Some(vec!["meeting.exe".into()]);
        sim.run_until(50_000);
        assert_eq!(sim.take_log(), log(&[]));

        sim.os.running = Some(Vec::new());
        sim.run_until(80_000);
        // The next 2 s check, at 52 s, sees the app gone and restarts the cycle.
        assert_eq!(sim.take_log(), log(&[(72_000, "Mini break in 10 seconds")]));
        assert_eq!(sim.os.process_reads.get(), 40);
    }

    #[test]
    fn exclusion_holds_when_the_process_list_fails_and_rests_during_a_pause() {
        let mut sim =
            Sim::new(r#","appExclusions":[{"rule":"pause","active":true,"commands":["meeting"]}]"#);
        sim.os.running = Some(vec!["meeting.exe".into()]);
        sim.run_until(10_000);
        sim.os.running = None;
        sim.run_until(50_000);
        assert_eq!(
            sim.take_log(),
            log(&[]),
            "a failed list is not a closed app"
        );

        sim.core
            .on_menu(MenuAction::PauseIndefinitely, sim.now, &sim.os);
        let reads = sim.os.process_reads.get();
        sim.run_until(100_000);
        assert_eq!(sim.os.process_reads.get(), reads, "no checks while paused");
    }

    #[test]
    fn resume_exclusion_allows_breaks_only_while_its_app_runs() {
        let mut sim =
            Sim::new(r#","appExclusions":[{"rule":"resume","active":true,"commands":["focus"]}]"#);
        sim.run_until(50_000);
        assert_eq!(sim.take_log(), log(&[]));

        sim.os.running = Some(vec!["focus-timer.exe".into()]);
        sim.run_until(75_000);
        assert_eq!(sim.take_log(), log(&[(72_000, "Mini break in 10 seconds")]));
    }

    #[test]
    fn pause_resume_and_toggle_commands() {
        let mut sim = Sim::new("");
        sim.command(&["pause", "-d", "1h"]);
        assert_eq!(status(&sim.core, 0), "Paused - Resuming in about 1 hour");
        sim.command(&["resume"]);
        assert!(!sim.core.tray(0).1);
        sim.command(&["toggle"]);
        assert_eq!(status(&sim.core, 0), "Paused Indefinitely");
        sim.command(&["toggle"]);
        assert!(!sim.core.tray(0).1);

        sim.command(&["pause", "-d", "soon"]);
        sim.command(&["unknown"]);
        assert!(!sim.core.tray(0).1, "invalid input changes nothing");

        sim.os.morning = Some(60_000);
        sim.command(&["pause", "-d", "until-morning"]);
        assert_eq!(status(&sim.core, 0), "Paused - Resuming in about 1 minute");
    }

    #[test]
    fn long_command_waits_then_shows_the_given_words() {
        let mut sim = Sim::new("");
        sim.run_until(5_000);
        sim.command(&["long", "-w", "1", "-T", "Stretch up!", "-t", "Go stretch!"]);
        sim.run_until(70_000);
        assert_eq!(sim.take_log(), log(&[(65_000, "Long break")]));
        assert_eq!(sim.last_text, "Stretch up!: Go stretch!");
    }

    #[test]
    fn mini_without_skip_sets_the_words_and_last_repeats_that_break() {
        let mut sim = Sim::new("");
        sim.command(&["mini", "-n", "-T", "Look away"]);
        sim.run_until(30_000);
        assert_eq!(sim.last_text, "Look away");

        sim.command(&["last"]);
        sim.run_until(45_000);
        assert_eq!(
            sim.take_log(),
            log(&[(20_000, "Mini break in 10 seconds"), (30_000, "Mini break"),]),
            "no repeat while a break runs"
        );
        sim.command(&["last"]);
        sim.run_until(45_100);
        assert_eq!(sim.take_log(), log(&[(45_100, "Mini break")]));
        assert_eq!(sim.last_text, "Look away");
    }

    #[test]
    fn manual_finish_keeps_the_window_until_finish_is_pressed() {
        let sounds = r#","miniBreakManualFinish":true,"miniBreakAudio":"wind-chime""#;
        let mut sim = Sim::new(sounds);
        sim.run_until(50_000);
        assert!(sim.window_open && sim.core.break_time(sim.now).unwrap().awaiting_finish);
        sim.press(BreakButton::Finish);
        assert!(!sim.window_open);
        assert_eq!(sim.sounds.last(), Some(&(50_000, "wind-chime".to_owned())));
        sim.run_until(75_000);
        assert_eq!(
            sim.take_log(),
            log(&[
                (20_000, "Mini break in 10 seconds"),
                (30_000, "Mini break"),
                // Finished at 50 s, so the next break is 30 s later. The Long break, due at
                // 90 s, takes its place.
                (70_000, "Long break in 10 seconds"),
            ])
        );
    }

    #[test]
    fn commands_press_break_buttons_and_open_settings() {
        let mut sim = Sim::new(r#","miniBreakPostpone":false"#);
        sim.run_until(31_000);
        sim.command(&["skip"]);
        assert!(!sim.window_open);
        sim.command(&["preferences"]);
        assert_eq!(sim.log.last(), Some(&(31_000, "settings".to_owned())));
    }

    #[test]
    fn postpone_and_skip_close_the_window_only_when_offered() {
        let mut sim = Sim::new(r#","miniBreakPostpone":true,"miniBreakAudio":"wind-chime""#);
        sim.run_until(31_000);
        sim.press(BreakButton::Skip(None));
        assert!(sim.window_open, "no skip while postponing is offered");
        sim.press(BreakButton::Postpone);
        assert!(!sim.window_open && !sim.core.planner.in_break());

        let mut sim = Sim::new(r#","miniBreakPostpone":false,"miniBreakAudio":"wind-chime""#);
        sim.run_until(31_000);
        sim.press(BreakButton::Finish);
        assert!(sim.window_open, "finish waits for the end of the time");
        sim.press(BreakButton::Skip(None));
        assert!(!sim.window_open);
        assert!(sim.sounds.is_empty(), "skip plays no end sound");
    }

    #[test]
    fn breaks_play_their_start_sound_and_their_end_sound_when_on_time() {
        let sounds = r#","miniBreakStartSound":"tic-toc","miniBreakAudio":"wind-chime""#;
        let mut sim = Sim::new(sounds);
        sim.run_until(41_000);
        assert_eq!(
            sim.sounds,
            [
                (30_000, "tic-toc".to_owned()),
                (40_000, "wind-chime".to_owned())
            ]
        );

        // "silence" plays nothing; silent notifications do not mute break sounds.
        let mut quiet = Sim::new(r#","miniBreakAudio":"silence""#);
        quiet.run_until(41_000);
        assert!(quiet.sounds.is_empty(), "{:?}", quiet.sounds);
        let mut silent = Sim::new(&format!("{sounds},\"silentNotifications\":true"));
        silent.run_until(41_000);
        assert_eq!(silent.sounds, sim.sounds);
    }

    #[test]
    fn break_activity_holds_and_reschedules_the_timer() {
        let mut sim = Sim::new("");
        sim.run_until(30_000);
        assert!(sim.core.watch_break_activity(31_000, 0));
        sim.now = 40_000;
        sim.signal(Signal::Timer);
        assert!(sim.window_open);
        assert_eq!(sim.core.break_time(sim.now).unwrap().remaining, 9_000);
        sim.away_since = Some(40_000);
        sim.now = 42_000;
        assert!(sim.core.watch_break_activity(sim.now, sim.idle()));
        sim.now = 50_999;
        sim.signal(Signal::Timer);
        assert!(sim.window_open);
        sim.now = 51_000;
        sim.signal(Signal::Timer);
        assert!(!sim.window_open);
    }

    #[test]
    fn a_break_that_an_exclusion_ends_plays_no_end_sound() {
        let mut sim =
            Sim::new(r#","appExclusions":[{"rule":"pause","active":true,"commands":["meeting"]}]"#);
        sim.run_until(31_000);
        sim.os.running = Some(vec!["meeting.exe".into()]);
        sim.run_until(45_000);
        assert!(
            !sim.core.planner.in_break(),
            "the exclusion ended the break"
        );
        // The default start sound is "silence"; the default end sound would be "crystal-glass".
        assert!(sim.sounds.is_empty(), "{:?}", sim.sounds);
    }

    #[test]
    fn quit_waits_for_the_end_of_a_strict_break() {
        let mut sim = Sim::new(r#","miniBreakStrictMode":true"#);
        sim.run_until(31_000);
        assert!(!sim.core.may_quit());
        sim.run_until(41_000);
        assert!(sim.core.may_quit());
    }

    #[test]
    fn only_active_time_brings_the_next_break_closer() {
        let mut sim = Sim::new(r#","countActiveTimeOnly":true,"naturalBreaks":false"#);
        sim.run_until(5_000);
        // The user leaves after the input at 5 s and comes back at 105 s.
        sim.away_since = Some(5_000);
        sim.run_until(105_000);
        assert_eq!(sim.take_log(), log(&[]), "nothing while away");
        sim.away_since = None;
        sim.run_until(130_000);
        let log = sim.take_log();
        let (at, title) = &log[0];
        assert_eq!(title, "Mini break in 10 seconds");
        // 10 s of the 20 s wait were used before the idle time (5 s of input plus 5 s until
        // idle), and the return is seen within one 2 s look plus the 1 s noise check.
        assert!((115_000..=118_500).contains(at), "{at}");
    }

    #[test]
    fn the_daily_limit_reminds_postpones_and_stops_for_the_day() {
        let limit = r#","miniBreak":false,"longBreak":false,"dailyLimit":true,
            "dailyLimitTime":60000,"dailyLimitPostponeTime":30000"#;
        let mut sim = Sim::new(limit);
        sim.run_until(70_000);
        let log = sim.take_log();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].1, "Daily limit");
        assert!((60_000..=62_000).contains(&log[0].0), "{:?}", log[0]);
        assert!(sim.core.on_daily_limit(true, sim.now) == vec![Effect::CloseDailyLimit]);
        sim.run_until(110_000);
        assert_eq!(sim.take_log().len(), 1, "again after 30 s more use");
        sim.core.on_daily_limit(false, sim.now);
        sim.run_until(500_000);
        assert!(sim.take_log().is_empty(), "done for today");
        let today = sim.core.today_statistics(sim.now);
        assert_eq!(
            (today.daily_limit_shown, today.daily_limit_stopped),
            (2, true)
        );
        assert!(today.active_ms.is_some_and(|ms| ms > 400_000));
    }

    #[test]
    fn a_new_day_seen_while_idle_gives_the_idle_time_to_neither_day() {
        let mut sim = Sim::new(r#","dailyLimit":true,"dailyLimitTime":36000000"#);
        sim.run_until(100_000);
        sim.away_since = Some(100_000);
        sim.now = 160_000;
        sim.os.next_day = true;
        sim.signal(Signal::Timer);
        let records = sim.core.statistics_to_save(sim.now);
        let active: Vec<_> = records
            .iter()
            .map(|r| (r.day.as_str(), r.active_ms))
            .collect();
        let [("2026-11-09", Some(old)), ("2026-11-10", Some(new))] = active[..] else {
            panic!("{active:?}");
        };
        assert!(old <= 105_000, "the idle minute is not counted: {old}");
        assert!(new >= 0, "{new}");
    }

    #[test]
    fn statistics_count_shown_completed_and_postponed_breaks() {
        let mut sim = Sim::new(r#","miniBreakPostpone":true,"miniBreakPostponeTime":10000"#);
        sim.run_until(31_000);
        sim.press(BreakButton::Postpone);
        sim.run_until(55_000);
        let today = sim.core.today_statistics(sim.now);
        assert_eq!(today.day, "2026-11-09");
        assert_eq!((today.mini.shown, today.mini.postponed), (2, 1));
        assert_eq!(today.mini.completed, 1);
        assert_eq!(
            today.active_ms, None,
            "no activity measured with both features off"
        );
        assert!(!sim.core.statistics_to_save(sim.now).is_empty());
        assert!(sim.core.statistics_to_save(sim.now).is_empty());
    }

    #[test]
    fn morning_pause_ends_after_sleep_and_other_pauses_replace_it() {
        for command in [false, true] {
            let mut sim = Sim::new("");
            sim.os.morning = Some(8 * HOUR_MS);
            if command {
                sim.command(&["pause", "-d", "until-morning"]);
            } else {
                sim.core
                    .on_menu(MenuAction::PauseUntilMorning, sim.now, &sim.os);
            }
            sim.os.wall_ms = 7 * HOUR_MS;
            sim.signal(Signal::Resume);
            assert!(sim.core.planner.paused());
            assert_eq!(sim.core.planner.deadline(), Some(HOUR_MS));
            sim.os.wall_ms = 9 * HOUR_MS;
            sim.signal(Signal::Resume);
            assert!(!sim.core.planner.paused());
            sim.core
                .on_menu(MenuAction::PauseUntilMorning, sim.now, &sim.os);
            sim.core
                .on_menu(MenuAction::PauseIndefinitely, sim.now, &sim.os);
            sim.os.wall_ms += 9 * HOUR_MS;
            sim.signal(Signal::Unlock);
            assert!(sim.core.planner.paused());
        }
    }

    #[test]
    fn active_time_is_checkpointed_after_ten_minutes() {
        let mut sim = Sim::new(
            r#","miniBreak":false,"longBreak":false,"dailyLimit":true,"dailyLimitTime":36000000"#,
        );
        sim.run_until(1_000);
        let _ = sim.core.statistics_to_save(sim.now);
        sim.core.statistics_saved(sim.now);
        sim.run_until(600_000);
        assert!(sim.core.statistics_to_save(sim.now).is_empty());
        sim.run_until(610_000);
        let saved = sim.core.statistics_to_save(sim.now);
        assert_eq!(saved.len(), 1);
        assert!(saved[0].active_ms.unwrap() >= 600_000);
    }

    #[test]
    fn final_save_rolls_over_to_the_current_day() {
        let mut sim = Sim::new(r#","dailyLimit":true,"dailyLimitTime":36000000"#);
        sim.run_until(60_000);
        sim.os.next_day = true;
        sim.core
            .prepare_final_statistics(sim.now, sim.idle(), &sim.os);
        let records = sim.core.statistics_to_save(sim.now);
        assert_eq!(
            records
                .iter()
                .map(|record| record.day.as_str())
                .collect::<Vec<_>>(),
            ["2026-11-09", "2026-11-10"]
        );
        assert_eq!(sim.core.today_statistics(sim.now).day, "2026-11-10");
    }

    #[test]
    fn activity_wake_does_not_pass_the_day_boundary() {
        let mut sim = Sim::new(
            r#","miniBreak":false,"longBreak":false,"dailyLimit":true,"dailyLimitTime":36000000"#,
        );
        sim.run_until(1_000);
        sim.os.boundary_ms = Some(100);
        assert_eq!(
            sim.core
                .next_wake(sim.now, sim.idle(), &sim.os)
                .unwrap()
                .delay,
            100
        );
    }

    #[test]
    fn postponed_daily_limit_survives_restart() {
        let settings = r#","miniBreak":false,"longBreak":false,"dailyLimit":true,"dailyLimitTime":60000,"dailyLimitPostponeTime":30000"#;
        let mut sim = Sim::new(settings);
        sim.run_until(70_000);
        sim.core.on_daily_limit(true, sim.now);
        let saved = sim.core.today_statistics(sim.now);
        let saved: DayStatistics =
            serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        assert!(saved.daily_limit_postponed_until.unwrap() > saved.active_ms.unwrap());
        let mut restarted = Sim::new(settings);
        restarted.core.restore_statistics(saved);
        restarted.run_until(10_000);
        assert!(restarted.take_log().is_empty());
        restarted.run_until(40_000);
        assert_eq!(restarted.take_log().len(), 1);
    }

    /// The owner's settings: a 3 min Long break every 45 min, one 5 min postpone.
    const LONG_ONLY: &str = r#","miniBreak":false,"longBreakEvery":2700000,"longBreakDuration":180000,
        "longBreakNotificationInterval":30000,"naturalBreaks":false,"longBreakPostpone":true,
        "longBreakPostponeTime":300000,"longBreakPostponesLimit":1"#;

    #[test]
    fn no_break_starts_while_the_user_is_away_unless_they_watch_something() {
        let quiet = r#","naturalBreaks":false,"miniBreakNotification":false,"longBreak":false"#;
        let mut sim = Sim::new(quiet);
        sim.away_since = Some(0);
        sim.run_until(HOUR_MS);
        let breaks = sim.take_log();
        assert!(
            breaks.last().unwrap().0 <= 600_000,
            "dozing ends after 10 min"
        );
        sim.away_since = None;
        sim.run_until(HOUR_MS + 40_000);
        let back = sim.take_log();
        assert_eq!(back.len(), 1, "a new cycle starts on return: {back:?}");
        assert!(back[0].0 >= HOUR_MS + 30_000);

        let mut watching = Sim::new(quiet);
        watching.os.media_playing = true;
        watching.away_since = Some(0);
        watching.run_until(HOUR_MS);
        let last = watching.take_log().last().unwrap().0;
        assert!(
            (2_000_000..=2_700_000).contains(&last),
            "watching ends after 45 min: {last}"
        );
    }

    #[test]
    fn the_long_break_warning_offers_start_now_and_one_postpone() {
        let mut sim = Sim::new(LONG_ONLY);
        sim.run_until(2_670_000);
        assert_eq!(sim.buttons, ["Start now", "In 5 minutes"]);
        sim.run_until(2_675_000);
        sim.command(&["postpone"]);
        sim.run_until(2_700_000);
        assert!(!sim.window_open, "postponed");
        assert_eq!(sim.core.today_statistics(sim.now).long.postponed, 1);
        sim.run_until(2_945_000);
        assert_eq!(sim.buttons, ["Start now"], "the postpone limit is used");
        sim.command(&["long"]);
        sim.run_until(2_946_000);
        assert!(sim.window_open);
    }

    /// Skips the first two Long breaks a minute in, at 15:00 on the wall clock.
    fn skip_twice(sim: &mut Sim) {
        sim.os.wall_ms = 15 * HOUR_MS;
        for start in [2_700_000, 5_460_000] {
            sim.run_until(start + 60_000);
            assert!(sim.window_open);
            if start == 5_460_000 {
                let view = sim.core.budget_view(sim.now, &sim.os).unwrap();
                assert!(view.last_skip && !view.mandatory);
                assert_eq!(
                    view.label,
                    "Last 2 breaks: 0 taken, 1 skipped · 1 skip left"
                );
            }
            sim.press(BreakButton::Skip(SkipReason::from_index(1)));
            assert!(!sim.window_open);
        }
    }

    #[test]
    fn starting_the_mandatory_break_yourself_gives_no_notice() {
        let mut sim = Sim::new(LONG_ONLY);
        skip_twice(&mut sim);
        sim.run_until(sim.now + 60_000);
        sim.take_log();
        sim.command(&["long"]);
        sim.run_until(sim.now + 5_000);
        let shown: Vec<_> = sim.take_log().into_iter().map(|(_, text)| text).collect();
        assert_eq!(shown, ["Mandatory break"]);
    }

    #[test]
    fn two_skips_make_the_next_long_break_mandatory_and_announced() {
        let mut sim = Sim::new(LONG_ONLY);
        skip_twice(&mut sim);
        assert_eq!(sim.core.skip_budget().left, 0);
        assert!(status(&sim.core, sim.now).contains("The next Long break is mandatory"));
        sim.take_log();
        sim.run_until(8_190_000);
        assert_eq!(
            sim.take_log(),
            log(&[
                (7_620_000, "Mandatory Long break in 10 minutes"),
                (8_190_000, "Long break in 30 seconds")
            ])
        );
        assert_eq!(
            sim.buttons,
            ["Start now"],
            "no postpone before a mandatory break"
        );
        sim.run_until(8_221_000);
        assert_eq!(sim.take_log(), log(&[(8_220_000, "Mandatory break")]));
        let time = sim.core.break_time(sim.now).unwrap();
        assert!(time.mandatory && !time.may_skip && !time.may_postpone);
        let view = sim.core.budget_view(sim.now, &sim.os).unwrap();
        assert_eq!(
            view.label,
            "Last 3 breaks: 0 taken, 2 skipped · no skips left until 18:12"
        );
        assert!(
            view.mandatory_text
                .starts_with("Announced at 15:00, when the skips ran out.")
        );
        sim.run_until(8_400_000);
        assert!(!sim.window_open);
        let today = sim.core.today_statistics(sim.now);
        use LongOutcome::{Skipped, Taken};
        assert_eq!(today.long_breaks, [Skipped, Skipped, Taken]);
        assert_eq!(today.skip_reasons.mid_thought, 2);
        assert!(
            sim.core.skip_budget().mandatory(),
            "both skips are still in the window"
        );
    }

    #[test]
    fn the_budget_continues_from_earlier_days_and_lock_is_no_skip() {
        let mut sim = Sim::new(LONG_ONLY);
        sim.core
            .restore_long_breaks(&[LongOutcome::Skipped, LongOutcome::Skipped]);
        assert!(status(&sim.core, 0).contains("mandatory"));
        sim.run_until(2_701_000);
        sim.signal(Signal::Lock);
        assert!(sim.core.today_statistics(sim.now).long_breaks.is_empty());
    }
}
