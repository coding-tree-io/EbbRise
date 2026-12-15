//! Break timing (the planner), pause-until-morning, and the pure rules the UI and tray use.
//! Platform-free: the caller passes the time in and carries out the returned events.

mod activity;
mod budget;
mod morning;
mod planner;
mod presence;
mod rules;

pub use activity::{Activity, ActivityMonitor, IDLE_AFTER_MS};
pub use budget::SkipBudget;
pub use morning::until_morning;
pub use planner::{BreakTime, BreaksPlanner, Event};
pub use presence::{DOZING_MS, WATCHING_MS, is_away, watching_matters};
pub use rules::{
    Display, Rect, allowed_audio_filename, allowed_image_filename, can_postpone, can_skip,
    exclusion_blocks, format_time_remaining, target_display, tray_icon_for_minutes,
    window_position,
};
pub use settings::{AppExclusion, MorningHour, Settings};
