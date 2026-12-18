//! Finding the apps that play audio, and listening to or changing the volume
//! of each one.
//!
//! Everything that talks to CoreAudio lives in this crate, which knows
//! nothing about the user interface. The modules that touch the realtime
//! audio thread or raw system calls are kept apart from the ones that do not.

mod apps;
#[deny(unsafe_code)]
mod dsp;
mod hal;
mod io_proc;
mod process_tap;
#[deny(unsafe_code)]
mod tap_session;

pub use apps::{AudioApp, app_icon_png, audio_apps};
pub use hal::AudioProcess;
pub use tap_session::{TapMode, TapSession, restore_apps_silenced_by_previous_run};
