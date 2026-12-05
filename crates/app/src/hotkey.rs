//! Global "show the app" hotkey (checkpoint 6). **Contract module**: the public items here are
//! fixed before parallel work. One agent implements the bodies with the `global-hotkey` crate;
//! another wires them into the app and the settings screen.
//!
//! - A hotkey is written as a string such as `"Alt+Super+D"` (⌥⌘D) or `"Ctrl+Alt+D"`: modifiers
//!   `Ctrl`, `Alt`, `Shift`, `Super` (Cmd on macOS, Win on Windows) joined with `+`, then one
//!   key: a letter `A`–`Z`, a digit `0`–`9`, or `F1`–`F12`. Parsing ignores case and spaces;
//!   [`Hotkey::to_string`] gives the canonical form. At least one of `Ctrl`, `Alt`, `Super` is
//!   required, so a plain letter can never be grabbed system-wide.
//! - The defaults are ⌥⌘D on macOS and Ctrl+Alt+D elsewhere ([`default_hotkey`]).
//! - Events arrive off the UI thread. The implementation installs a handler that calls
//!   `ctx.request_repaint()`, so a hidden or unfocused window still wakes up. Then
//!   [`HotkeyService::poll`] (called every frame) sends the `ViewportCommand`s that show,
//!   unminimize and focus the window, and returns `true` so the app can focus the search box.
//! - Failure never stops the app: if registration fails (e.g. another app owns the combination),
//!   the error is returned to the caller, which shows it in the status line.

// Until the app wires it in (CP6 merge); remove this then.
#![allow(dead_code)]

use std::fmt;
use std::str::FromStr;

/// A parsed hotkey.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
    /// Canonical key name: `A`–`Z`, `0`–`9` or `F1`–`F12`.
    pub key: String,
}

/// Why a hotkey string or a registration was rejected. The `Display` text is shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyError(pub String);

impl fmt::Display for HotkeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HotkeyError {}

impl FromStr for Hotkey {
    type Err = HotkeyError;
    fn from_str(s: &str) -> Result<Hotkey, HotkeyError> {
        let _ = s;
        todo!()
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let _ = f;
        todo!()
    }
}

/// ⌥⌘D on macOS (`Alt+Super+D`), Ctrl+Alt+D elsewhere.
pub fn default_hotkey() -> Hotkey {
    todo!()
}

/// The registered global hotkey. Create it once, on the main thread, after the window exists
/// (in `App::new`); drop it to unregister.
pub struct HotkeyService {
    _private: (),
}

impl HotkeyService {
    /// Registers `hotkey` and installs the wake-up handler on `ctx`.
    pub fn new(ctx: &eframe::egui::Context, hotkey: &Hotkey) -> Result<HotkeyService, HotkeyError> {
        let _ = (ctx, hotkey);
        todo!()
    }

    /// Replaces the registered hotkey. On error the previous one stays registered.
    pub fn set(&mut self, hotkey: &Hotkey) -> Result<(), HotkeyError> {
        let _ = hotkey;
        todo!()
    }

    /// The hotkey currently registered.
    pub fn current(&self) -> &Hotkey {
        todo!()
    }

    /// Call once per frame. If the hotkey was pressed since the last call, sends the viewport
    /// commands that show, unminimize and focus the window, and returns `true`.
    pub fn poll(&mut self, ctx: &eframe::egui::Context) -> bool {
        let _ = ctx;
        todo!()
    }
}
