//! Messages between the engine and its unelevated helpers. One JSON object per line, at most `MAX_LINE` bytes.
//! Rule: any program of this user can connect, so no message may do more than that program could do by itself.
//! Never add: start a program, end a process, type text, open a path, or a stream of raw keys.
use crate::cmd::{OverlayKey, QuickLookOp};
use crate::config::{Config, ConfigError};
use crate::driver::Driver;
use crate::key::Chord;
use serde::{Deserialize, Serialize};

/// Version of this program as one number: 1.2.3 is 10203. Both ends of a pipe must be the same build.
pub const BUILD: u32 = num(env!("CARGO_PKG_VERSION_MAJOR")) * 10_000 + num(env!("CARGO_PKG_VERSION_MINOR")) * 100 + num(env!("CARGO_PKG_VERSION_PATCH"));
const fn num(s: &str) -> u32 { match u32::from_str_radix(s, 10) { Ok(n) => n, Err(_) => 0 } }
pub const MAX_LINE: usize = 16 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ToEngine {
    /// Must be the first message, within 2 s. Never change the shape of `Hello`, `Quit` and `WrongBuild`: a newer version uses them to replace an older one.
    Hello { build: u32, role: Role },
    // From the settings window.
    GetState, SetEnabled(bool), SetConfig(Config), RecordChord, CancelRecord, DisableStartAtLogin, Quit,
    // From the agent. Ignored unless the connection belongs to the agent process the engine started.
    // `true` is repeated every second while it is so: the engine forgets it after 3 s of silence.
    OverlayActive(bool), QuickLookOpen(bool),
    /// Something the user must hear about, shown as a tray notification.
    Problem(Problem),
    /// The level of the Apple keyboard's battery, every few minutes. None: not known. The engine also forgets it when this connection ends.
    Battery(Option<Battery>),
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Role { Settings, Agent }

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum FromEngine {
    /// Answer to a `Hello` from another build. After it the engine accepts only `Quit` on this connection.
    WrongBuild { running: u32 },
    // To the settings window.
    State(State),
    /// None: cancelled or timed out.
    Recorded(Option<Chord>),
    Rejected(ConfigError),
    // To the agent.
    Shot { area: bool, clipboard: bool }, Overlay(OverlayKey), QuickLook(QuickLookOp), AppSettings,
    /// ctrl+shift+Eject and option+cmd+Eject, after all keys of the shortcut are up.
    DisplaysOff, Sleep,
    /// Switched off or locked: close the overlay and the preview.
    CloseAll,
    /// Read the battery level now. `log`: the Magic Utilities integration is in effect, so its log may be used. Until this comes it is not.
    Battery { log: bool },
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct State { pub enabled: bool, pub elevated: bool, pub config: Config, pub notes: Notes, pub battery: Option<Battery> }
/// Facts the settings window explains in words.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct Notes {
    /// From `devices::look`.
    pub apple_keyboard: bool,
    /// Also from `devices::look`: what was found, whatever the dropdown says. The window asks `driver::Integration` what it means.
    pub driver: Driver,
    /// From `task::state`.
    pub start_at_login: bool,
    /// From `hook::register_toggle`.
    pub toggle_hotkey_taken: bool,
    /// From `store`. `not_saved`: the file belongs to a newer version, or the last save failed. Changes last until the app restarts.
    pub config_was_damaged: bool, pub not_saved: bool,
    /// From `launch::peek_runs`, asked when the settings window connects: PowerToys Peek would open its preview as well.
    pub peek_running: bool,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Problem { ScreenshotNotSaved, ClipboardBusy, CaptureFailed, /** In percent. */ KeyboardBatteryLow(u8) }

/// Shown only through the texts of `mbw_win::battery`, which say how old the value is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Battery {
    pub percent: u8,
    /// None: not known.
    pub charging: Option<bool>,
    pub source: BatterySource,
    /// When the keyboard had this level, in seconds since 1970. For `Windows` the time we asked, because Windows does not say.
    pub at: u64,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum BatterySource { Keyboard, Windows, /** From its log, so never the present level. */ MagicUtilities }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn json() { let m = ToEngine::SetConfig(Config::default()); let s = serde_json::to_string(&m).unwrap(); assert!(s.len() < MAX_LINE && !s.contains('\n')); assert_eq!(serde_json::from_str::<ToEngine>(&s).unwrap(), m); }
    #[test] fn to_the_agent() { for (m, s) in [(FromEngine::DisplaysOff, "\"DisplaysOff\""), (FromEngine::Sleep, "\"Sleep\"")] { assert_eq!(serde_json::to_string(&m).unwrap(), s); assert_eq!(serde_json::from_str::<FromEngine>(s).unwrap(), m) } }
    #[test] fn battery() {
        for m in [ToEngine::Battery(None), ToEngine::Battery(Some(Battery { percent: 86, charging: Some(true), source: BatterySource::Keyboard, at: 1_798_400_000 })), ToEngine::Problem(Problem::KeyboardBatteryLow(9))] { assert_eq!(serde_json::from_str::<ToEngine>(&serde_json::to_string(&m).unwrap()).unwrap(), m) }
    }
}
