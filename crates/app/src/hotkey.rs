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

use std::fmt;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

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

/// Canonical form of a key name (`a` -> `A`, `f5` -> `F5`), or `None` if it is not supported.
fn canonical_key(token: &str) -> Option<String> {
    let up = token.to_ascii_uppercase();
    let mut chars = up.chars();
    let first = chars.next()?;
    let ok = if chars.next().is_none() {
        first.is_ascii_uppercase() || first.is_ascii_digit()
    } else if let Some(n) = up.strip_prefix('F') {
        // No leading zeros: `F01` is not a key name.
        !n.starts_with('0') && n.parse::<u8>().is_ok_and(|n| (1..=12).contains(&n))
    } else {
        false
    };
    ok.then_some(up)
}

impl FromStr for Hotkey {
    type Err = HotkeyError;
    fn from_str(s: &str) -> Result<Hotkey, HotkeyError> {
        let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        if compact.is_empty() {
            return Err(HotkeyError("The hotkey is empty".into()));
        }
        let mut hk = Hotkey {
            ctrl: false,
            alt: false,
            shift: false,
            super_key: false,
            key: String::new(),
        };
        let parts: Vec<&str> = compact.split('+').collect();
        let (key_part, mods) = parts.split_last().expect("split yields at least one part");
        for m in mods {
            let flag = match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => &mut hk.ctrl,
                "alt" | "option" => &mut hk.alt,
                "shift" => &mut hk.shift,
                "super" | "cmd" | "command" | "win" | "meta" => &mut hk.super_key,
                "" => return Err(HotkeyError(format!("Malformed hotkey \"{s}\""))),
                _ if canonical_key(m).is_some() => {
                    return Err(HotkeyError(
                        "A hotkey takes exactly one key, after the modifiers".into(),
                    ));
                }
                _ => return Err(HotkeyError(format!("Unknown modifier \"{m}\""))),
            };
            if *flag {
                return Err(HotkeyError(format!("Modifier \"{m}\" is repeated")));
            }
            *flag = true;
        }
        if key_part.is_empty() {
            return Err(HotkeyError(format!("The hotkey \"{s}\" has no key")));
        }
        hk.key = canonical_key(key_part).ok_or_else(|| {
            HotkeyError(format!(
                "Unknown key \"{key_part}\" (use A-Z, 0-9 or F1-F12)"
            ))
        })?;
        if !(hk.ctrl || hk.alt || hk.super_key) {
            return Err(HotkeyError(
                "A hotkey needs at least one of Ctrl, Alt or Super (Cmd/Win)".into(),
            ));
        }
        Ok(hk)
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (on, name) in [
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
            (self.super_key, "Super"),
        ] {
            if on {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(&self.key)
    }
}

/// ⌥⌘D on macOS (`Alt+Super+D`), Ctrl+Alt+D elsewhere.
pub fn default_hotkey() -> Hotkey {
    let text = if cfg!(target_os = "macos") {
        "Alt+Super+D"
    } else {
        "Ctrl+Alt+D"
    };
    text.parse().expect("the default hotkey is valid")
}

fn code_for(key: &str) -> Option<Code> {
    Some(match key {
        "A" => Code::KeyA,
        "B" => Code::KeyB,
        "C" => Code::KeyC,
        "D" => Code::KeyD,
        "E" => Code::KeyE,
        "F" => Code::KeyF,
        "G" => Code::KeyG,
        "H" => Code::KeyH,
        "I" => Code::KeyI,
        "J" => Code::KeyJ,
        "K" => Code::KeyK,
        "L" => Code::KeyL,
        "M" => Code::KeyM,
        "N" => Code::KeyN,
        "O" => Code::KeyO,
        "P" => Code::KeyP,
        "Q" => Code::KeyQ,
        "R" => Code::KeyR,
        "S" => Code::KeyS,
        "T" => Code::KeyT,
        "U" => Code::KeyU,
        "V" => Code::KeyV,
        "W" => Code::KeyW,
        "X" => Code::KeyX,
        "Y" => Code::KeyY,
        "Z" => Code::KeyZ,
        "0" => Code::Digit0,
        "1" => Code::Digit1,
        "2" => Code::Digit2,
        "3" => Code::Digit3,
        "4" => Code::Digit4,
        "5" => Code::Digit5,
        "6" => Code::Digit6,
        "7" => Code::Digit7,
        "8" => Code::Digit8,
        "9" => Code::Digit9,
        "F1" => Code::F1,
        "F2" => Code::F2,
        "F3" => Code::F3,
        "F4" => Code::F4,
        "F5" => Code::F5,
        "F6" => Code::F6,
        "F7" => Code::F7,
        "F8" => Code::F8,
        "F9" => Code::F9,
        "F10" => Code::F10,
        "F11" => Code::F11,
        "F12" => Code::F12,
        _ => return None,
    })
}

fn to_global(hotkey: &Hotkey) -> Result<HotKey, HotkeyError> {
    let code = code_for(&hotkey.key)
        .ok_or_else(|| HotkeyError(format!("Unsupported key \"{}\"", hotkey.key)))?;
    let mut mods = Modifiers::empty();
    mods.set(Modifiers::CONTROL, hotkey.ctrl);
    mods.set(Modifiers::ALT, hotkey.alt);
    mods.set(Modifiers::SHIFT, hotkey.shift);
    // `META` is the non-deprecated name; every backend treats it like `SUPER`.
    mods.set(Modifiers::META, hotkey.super_key);
    Ok(HotKey::new(Some(mods), code))
}

/// State shared with the `global-hotkey` event handler. The crate allows one handler per
/// process, installed once and never replaced, so the handler reads this instead of capturing
/// a particular service.
struct Shared {
    /// Id of the registered hotkey; events for other ids are ignored.
    id: AtomicU32,
    /// Set by the handler on a key press, cleared by [`HotkeyService::poll`].
    pressed: AtomicBool,
    ctx: Mutex<Option<egui::Context>>,
}

fn shared() -> &'static Arc<Shared> {
    static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();
    SHARED.get_or_init(|| {
        let shared = Arc::new(Shared {
            id: AtomicU32::new(0),
            pressed: AtomicBool::new(false),
            ctx: Mutex::new(None),
        });
        let handler_state = Arc::clone(&shared);
        // Runs on the platform's event thread, not the UI thread.
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state() == HotKeyState::Pressed
                && event.id() == handler_state.id.load(Ordering::SeqCst)
            {
                handler_state.pressed.store(true, Ordering::SeqCst);
                if let Ok(ctx) = handler_state.ctx.lock()
                    && let Some(ctx) = ctx.as_ref()
                {
                    ctx.request_repaint();
                }
            }
        }));
        shared
    })
}

/// How long after a press `poll` repeats `Focus`. On macOS, un-minimizing is animated and
/// winit ignores `Focus` while the window is still minimized, so the first one can be lost.
const REFOCUS_AFTER: Duration = Duration::from_millis(250);

/// The registered global hotkey. Create it once, on the main thread, after the window exists
/// (in `App::new`); drop it to unregister.
pub struct HotkeyService {
    manager: GlobalHotKeyManager,
    registered: HotKey,
    current: Hotkey,
    shared: Arc<Shared>,
    /// When to send `Focus` a second time (see [`REFOCUS_AFTER`]).
    refocus_at: Option<Instant>,
}

fn register_error(hotkey: &Hotkey, e: &global_hotkey::Error) -> HotkeyError {
    match e {
        global_hotkey::Error::AlreadyRegistered(_) => {
            HotkeyError(format!("{hotkey} is already in use by another application"))
        }
        other => HotkeyError(format!("Could not register {hotkey}: {other}")),
    }
}

impl HotkeyService {
    /// Registers `hotkey` and installs the wake-up handler on `ctx`.
    pub fn new(ctx: &eframe::egui::Context, hotkey: &Hotkey) -> Result<HotkeyService, HotkeyError> {
        let global = to_global(hotkey)?;
        let shared = Arc::clone(shared());
        let manager = GlobalHotKeyManager::new()
            .map_err(|e| HotkeyError(format!("Global hotkeys are unavailable: {e}")))?;
        manager
            .register(global)
            .map_err(|e| register_error(hotkey, &e))?;
        shared.id.store(global.id(), Ordering::SeqCst);
        shared.pressed.store(false, Ordering::SeqCst);
        if let Ok(mut slot) = shared.ctx.lock() {
            *slot = Some(ctx.clone());
        }
        Ok(HotkeyService {
            manager,
            registered: global,
            current: hotkey.clone(),
            shared,
            refocus_at: None,
        })
    }

    /// Replaces the registered hotkey. On error the previous one stays registered.
    pub fn set(&mut self, hotkey: &Hotkey) -> Result<(), HotkeyError> {
        if *hotkey == self.current {
            return Ok(());
        }
        let global = to_global(hotkey)?;
        self.manager
            .register(global)
            .map_err(|e| register_error(hotkey, &e))?;
        // Switch the handler to the new id first, so a press is never lost in between.
        self.shared.id.store(global.id(), Ordering::SeqCst);
        // Failing to release the old one is not worth failing the change for: it only means the
        // old combination stays grabbed until the app exits.
        let _ = self.manager.unregister(self.registered);
        self.registered = global;
        self.current = hotkey.clone();
        Ok(())
    }

    /// The hotkey currently registered.
    pub fn current(&self) -> &Hotkey {
        &self.current
    }

    /// Call once per frame. If the hotkey was pressed since the last call, sends the viewport
    /// commands that show, unminimize and focus the window, and returns `true`.
    ///
    /// On macOS `Focus` activates the app (`activateIgnoringOtherApps`) and orders the window
    /// front, but winit ignores it while the window is minimized or hidden, and un-minimizing is
    /// animated. So `Focus` is sent again [`REFOCUS_AFTER`] later (this schedules a repaint).
    pub fn poll(&mut self, ctx: &eframe::egui::Context) -> bool {
        use eframe::egui::ViewportCommand;
        if self.shared.pressed.swap(false, Ordering::SeqCst) {
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            self.refocus_at = Some(Instant::now() + REFOCUS_AFTER);
            ctx.request_repaint_after(REFOCUS_AFTER);
            return true;
        }
        if let Some(at) = self.refocus_at {
            let now = Instant::now();
            if now >= at {
                self.refocus_at = None;
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            } else {
                ctx.request_repaint_after(at - now);
            }
        }
        false
    }
}

impl Drop for HotkeyService {
    fn drop(&mut self) {
        let _ = self.manager.unregister(self.registered);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Result<Hotkey, HotkeyError> {
        s.parse()
    }

    #[test]
    fn round_trips() {
        for s in [
            "Alt+Super+D",
            "Ctrl+Alt+D",
            "Ctrl+Shift+F12",
            "Ctrl+Alt+Shift+Super+0",
            "Super+F1",
            "Ctrl+9",
        ] {
            let hk = parse(s).unwrap();
            assert_eq!(hk.to_string(), s);
            assert_eq!(parse(&hk.to_string()).unwrap(), hk);
        }
    }

    #[test]
    fn canonical_order_and_fields() {
        let hk = parse("super+shift+ctrl+q").unwrap();
        assert_eq!(hk.to_string(), "Ctrl+Shift+Super+Q");
        assert!(hk.ctrl && hk.shift && hk.super_key && !hk.alt);
        assert_eq!(hk.key, "Q");
    }

    #[test]
    fn case_and_space_insensitive() {
        let a = parse("  ctrl + ALT +  d ").unwrap();
        assert_eq!(a, parse("Ctrl+Alt+D").unwrap());
        assert_eq!(parse("alt+super+f5").unwrap().to_string(), "Alt+Super+F5");
        assert_eq!(parse("Ctrl+Alt+d").unwrap().key, "D");
    }

    #[test]
    fn modifier_aliases() {
        assert_eq!(
            parse("Cmd+Option+D").unwrap(),
            parse("Super+Alt+D").unwrap()
        );
        assert_eq!(
            parse("Control+Win+1").unwrap(),
            parse("Ctrl+Super+1").unwrap()
        );
    }

    #[test]
    fn rejects() {
        for bad in [
            "",
            "   ",
            "D",
            "Shift+D",
            "Ctrl+Alt",
            "Ctrl+Alt+",
            "+Ctrl+D",
            "Ctrl++D",
            "Ctrl+Alt+Enter",
            "Ctrl+Alt+F13",
            "Ctrl+Alt+F0",
            "Ctrl+Alt+F01",
            "Ctrl+Alt+AB",
            "Ctrl+A+B",
            "Ctrl+Ctrl+D",
            "Hyper+D",
            "Ctrl+Alt+é",
        ] {
            let err = parse(bad).expect_err(bad);
            assert!(!err.to_string().is_empty(), "{bad}");
        }
    }

    #[test]
    fn default_per_platform() {
        let d = default_hotkey();
        if cfg!(target_os = "macos") {
            assert_eq!(d.to_string(), "Alt+Super+D");
            assert!(d.alt && d.super_key && !d.ctrl);
        } else {
            assert_eq!(d.to_string(), "Ctrl+Alt+D");
            assert!(d.ctrl && d.alt && !d.super_key);
        }
        assert_eq!(parse(&d.to_string()).unwrap(), d);
    }

    #[test]
    fn every_key_maps_to_a_code() {
        let keys = ('A'..='Z')
            .map(String::from)
            .chain((0..=9).map(|n| n.to_string()))
            .chain((1..=12).map(|n| format!("F{n}")));
        for k in keys {
            assert_eq!(canonical_key(&k).as_deref(), Some(k.as_str()));
            assert!(code_for(&k).is_some(), "{k}");
        }
    }

    #[test]
    fn global_conversion_distinguishes_hotkeys() {
        let id = |s: &str| to_global(&parse(s).unwrap()).unwrap().id();
        assert_ne!(id("Ctrl+Alt+D"), id("Ctrl+Alt+E"));
        assert_ne!(id("Ctrl+Alt+D"), id("Ctrl+Shift+D"));
        assert_eq!(id("Ctrl+Alt+D"), id("alt+ctrl+d"));
    }

    /// Real registration with the OS. Run by hand: `cargo test -p app hotkey -- --ignored`.
    /// Registers and replaces a hotkey and drops the service; sends no key events.
    #[test]
    #[ignore = "talks to the OS hotkey service"]
    fn registers_and_unregisters_with_the_os() {
        let ctx = egui::Context::default();
        let mut svc = HotkeyService::new(&ctx, &default_hotkey()).expect("register default");
        assert_eq!(svc.current(), &default_hotkey());
        assert!(!svc.poll(&ctx));
        let other = parse("Ctrl+Alt+Shift+Super+F9").unwrap();
        svc.set(&other).expect("switch");
        assert_eq!(svc.current(), &other);
        // The old combination is free again, so a second service can take it.
        let again = HotkeyService::new(&ctx, &default_hotkey()).expect("re-register");
        drop(again);
        drop(svc);
    }
}
