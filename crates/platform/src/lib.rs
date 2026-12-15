//! Windows adapters: signal window and timer, clocks, Focus Assist, running processes, toasts,
//! sounds, autostart, single instance, the input block during breaks and one HTTPS GET.
//! Each turns an OS feature into plain values; no domain types here (ADR 0002).

mod autostart;
mod clock;
mod focus_assist;
mod front;
mod http;
mod input_block;
mod instance;
mod media;
mod processes;
mod screen;
mod signals;
pub mod sound;
mod title_bar;
pub mod toast;

pub use autostart::{autostart_command, set_autostart};
pub use clock::{awake_ms, idle_ms};
pub use focus_assist::full_screen_busy;
pub use front::{bring_to_front, lock_window};
pub use http::https_get;
pub use input_block::InputBlock;
pub use instance::{attach_parent_console, is_first_instance};
pub use media::{MediaControl, media_playing};
pub use processes::running_process_names;
pub use screen::{Display, Displays, Rect, displays, primary_screen_size, small_icon_size};
pub use signals::{Signal, SignalWindow, running_app_window, send_command};
pub use title_bar::title_bar;
