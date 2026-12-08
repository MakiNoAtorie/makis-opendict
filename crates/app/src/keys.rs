//! The app's keyboard shortcuts, read (and consumed) once per frame before any widget sees
//! the input. "Cmd" is Cmd on macOS and Ctrl elsewhere unless noted.
//!
//! - **Cmd+L**: focus the search box and select its text (from any screen).
//! - **↑ / ↓**: move the selection in the active list (Results, History or Favorites) and
//!   scroll it into view, also while the search box has focus. In Results the entry follows
//!   the selection (not a visit yet: it becomes one on Enter, or after the typing pause).
//! - **Enter**: open the selected item (a visit). Only while the search box or nothing has
//!   focus, so Enter on a focused button still presses the button.
//! - **Esc**: closes Settings/About; on the main screen it leaves the search box (egui's
//!   default), after which Alt+←/→ navigate even on macOS.
//! - **Back / forward**:
//!   - Cmd+[ / Cmd+] on macOS, matched on egui's `key` with extra Alt/Shift allowed. On a
//!     Latin American layout `[` is typed with Option, so Cmd+Option+[ should arrive as `[`
//!     with Alt; the key at the US `[` position is a dead accent there, and egui-winit then
//!     falls back to the physical key, so Cmd+´ also arrives as `[`. The physical key is not
//!     matched on its own: on Spanish layouts the US `]` position is the `+` key, and Cmd++
//!     must stay "bigger text". Not verified on real hardware, hence the layout-independent
//!     alternatives below.
//!   - Alt+← / Alt+→ (layout-independent). On Windows/Linux always. On macOS, where
//!     Alt+←/→ is also "move by word", they navigate unless you are editing in the search
//!     box: they navigate when the box is not focused, is empty, or has all its text selected
//!     (the state after opening an entry, going back/forward or Cmd+L).
//!   - The mouse's back/forward buttons.
//! - **Cmd + / Cmd − / Cmd 0**: text size up/down/reset. `+` is accepted as `Key::Plus` or
//!   `Key::Equals` (US layouts put `+` on Shift+=), with extra Shift/Alt allowed, so layouts
//!   with a base `+` key (Spanish, Latin American, German) and the numpad work. No text
//!   events are involved: egui-winit sends none while Cmd/Ctrl is held. egui's own
//!   `zoom_with_keyboard` is off.
//! - **Cmd+Shift+C**: copy the entry as plain text (Cmd+C copies the selected text).
//! - **Cmd+Shift+← / Cmd+Shift+→** (Ctrl+Shift+←/→ off macOS): switch to the previous/next
//!   direction (Synonyms, ES→EN, EN→ES, wrapping around), focus the search box with its text
//!   selected, and search the query in the new direction. On the main screen always, so in
//!   the search box these keys no longer select to the line start/end (macOS) or by word
//!   (Windows/Linux); Cmd/Ctrl+←/→ without Shift still move the cursor.

use eframe::egui::{Event, InputState, Key, Modifiers, PointerButton};

use crate::fonts::Zoom;

/// What the frame's input asked for.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Keys {
    pub focus_search: bool,
    pub back: bool,
    pub forward: bool,
    pub copy: bool,
    pub zoom: Option<Zoom>,
    /// −1 for Cmd+Shift+←, +1 for Cmd+Shift+→ (summed over the frame's presses): steps through
    /// [`dict_core::Direction::ALL`].
    pub direction_by: i32,
    /// −1 for ↑, +1 for ↓ (summed over the frame's presses).
    pub move_by: i32,
    pub enter: bool,
    pub escape: bool,
}

/// The state the shortcuts depend on.
#[derive(Debug, Clone, Copy)]
pub struct KeyContext {
    pub mac: bool,
    /// Alt+←/→ navigate ([`alt_arrows_navigate`]).
    pub alt_arrows: bool,
    /// ↑/↓/Enter act on the lists (main screen, focus on the search box or nowhere).
    pub list_keys: bool,
    /// Cmd+Shift+←/→ switch the direction (main screen with a database).
    pub direction_keys: bool,
}

/// Removes the key presses matching `pred(key, physical_key, modifiers)`; returns how many.
fn consume(i: &mut InputState, pred: impl Fn(Key, Option<Key>, Modifiers) -> bool) -> usize {
    let mut n = 0;
    i.events.retain(|e| match e {
        Event::Key {
            key,
            physical_key,
            pressed: true,
            modifiers,
            ..
        } if pred(*key, *physical_key, *modifiers) => {
            n += 1;
            false
        }
        _ => true,
    });
    n
}

/// Reads and consumes the shortcuts of this frame.
pub fn read(i: &mut InputState, cx: KeyContext) -> Keys {
    let mut k = Keys::default();
    let only = |m: Modifiers| m.is_none();
    // Cmd (Ctrl off macOS), any Shift/Alt.
    let cmd = |m: Modifiers| m.command && (cx.mac || !m.mac_cmd);

    k.copy = consume(i, |key, _, m| {
        key == Key::C && m.command && m.shift && !m.alt
    }) > 0;
    k.focus_search = consume(i, |key, _, m| key == Key::L && cmd(m)) > 0;

    let bracket = |want: Key| {
        move |key: Key, _: Option<Key>, m: Modifiers| cx.mac && m.mac_cmd && key == want
    };
    k.back = consume(i, bracket(Key::OpenBracket)) > 0;
    k.forward = consume(i, bracket(Key::CloseBracket)) > 0;
    if cx.alt_arrows {
        let alt = |m: Modifiers| m.alt && !m.command && !m.ctrl && !m.shift && !m.mac_cmd;
        k.back |= consume(i, |key, _, m| key == Key::ArrowLeft && alt(m)) > 0;
        k.forward |= consume(i, |key, _, m| key == Key::ArrowRight && alt(m)) > 0;
    }
    k.back |= i.pointer.button_pressed(PointerButton::Extra1);
    k.forward |= i.pointer.button_pressed(PointerButton::Extra2);

    // Reset first, as egui does (Cmd+0 never also counts as a step).
    if consume(i, |key, _, m| key == Key::Num0 && cmd(m)) > 0 {
        k.zoom = Some(Zoom::Reset);
    } else {
        let ins = consume(i, |key, _, m| {
            matches!(key, Key::Plus | Key::Equals) && cmd(m)
        });
        let outs = consume(i, |key, _, m| key == Key::Minus && cmd(m));
        k.zoom = match ins.cmp(&outs) {
            std::cmp::Ordering::Greater => Some(Zoom::In),
            std::cmp::Ordering::Less => Some(Zoom::Out),
            std::cmp::Ordering::Equal => None,
        };
    }

    if cx.direction_keys {
        // Shift required, no Alt; on macOS Cmd only (not Ctrl).
        let arrow_cmd = |m: Modifiers| cmd(m) && m.shift && !m.alt && !(cx.mac && m.ctrl);
        let next = consume(i, |key, _, m| key == Key::ArrowRight && arrow_cmd(m));
        let prev = consume(i, |key, _, m| key == Key::ArrowLeft && arrow_cmd(m));
        k.direction_by = i32::try_from(next).unwrap_or(i32::MAX) - i32::try_from(prev).unwrap_or(0);
    }
    if cx.list_keys {
        let down = consume(i, |key, _, m| key == Key::ArrowDown && only(m));
        let up = consume(i, |key, _, m| key == Key::ArrowUp && only(m));
        k.move_by = i32::try_from(down).unwrap_or(i32::MAX) - i32::try_from(up).unwrap_or(0);
        k.enter = consume(i, |key, _, m| key == Key::Enter && only(m)) > 0;
    }
    // Not consumed: egui also uses Esc to leave the focused widget.
    k.escape = i.key_pressed(Key::Escape);
    k
}

/// Whether Alt+←/→ navigate (see the module docs): always on platforms other than macOS; on
/// macOS unless the search box has focus and is being edited (non-empty text that is not all
/// selected).
/// `selection`: the search box's selected char range (`None`: unknown).
pub fn alt_arrows_navigate(
    mac: bool,
    search_focused: bool,
    text: &str,
    selection: Option<(usize, usize)>,
) -> bool {
    if !mac || !search_focused || text.is_empty() {
        return true;
    }
    let len = text.chars().count();
    matches!(selection, Some((a, b)) if a.min(b) == 0 && a.max(b) == len)
}

/// Moves a selection over `n` items by `by`, clamped to the ends; nothing selected starts at
/// the first item (↓) or the last (↑). `None` if there are no items.
pub fn step(selected: Option<usize>, n: usize, by: i32) -> Option<usize> {
    if n == 0 {
        return None;
    }
    let last = n - 1;
    match selected {
        None if by > 0 => Some(0),
        None if by < 0 => Some(last),
        None => None,
        Some(s) => {
            let s = s.min(last);
            let mag = usize::try_from(by.unsigned_abs()).unwrap_or(usize::MAX);
            Some(if by >= 0 {
                s.saturating_add(mag).min(last)
            } else {
                s.saturating_sub(mag)
            })
        }
    }
}

/// The scroll offset that brings `top..bottom` (content coordinates) into a viewport of
/// height `view` scrolled to `offset`; `None` if it is already fully visible.
pub fn scroll_into_view(offset: f32, view: f32, top: f32, bottom: f32) -> Option<f32> {
    // A row taller than the view keeps its top visible.
    let to = if top < offset {
        top
    } else if bottom > offset + view {
        (bottom - view).min(top).max(0.0)
    } else {
        return None;
    };
    (to != offset).then_some(to)
}

/// The hotkey string (`crate::hotkey` syntax) for a key press captured in the Settings
/// screen, e.g. `Alt+Super+D`. Uses the physical key when known (the global hotkey is
/// registered by key position, and Option+letter on macOS has no Latin logical key).
/// `None` for keys a hotkey cannot use (only `A`–`Z`, `0`–`9`, `F1`–`F12`).
pub fn combo_string(key: Key, physical: Option<Key>, m: Modifiers) -> Option<String> {
    let key = physical.unwrap_or(key);
    let name = key.name();
    let ok = match name.len() {
        1 => name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()),
        2 | 3 => {
            name.starts_with('F') && name[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n))
        }
        _ => false,
    };
    if !ok {
        return None;
    }
    let mut parts = Vec::new();
    // `Modifiers::ctrl` is the real Ctrl key on every OS; `mac_cmd` is Cmd.
    if m.ctrl {
        parts.push("Ctrl");
    }
    if m.alt {
        parts.push("Alt");
    }
    if m.shift {
        parts.push("Shift");
    }
    if m.mac_cmd {
        parts.push("Super");
    }
    parts.push(name);
    Some(parts.join("+"))
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Context, RawInput};

    use super::*;

    fn key(key: Key, physical: Option<Key>, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: physical,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// Runs one headless frame with `events` and reads the shortcuts.
    fn run(events: Vec<Event>, cx: KeyContext) -> (Keys, usize) {
        let ctx = Context::default();
        let mut out = (Keys::default(), 0);
        ctx.run_ui(
            RawInput {
                events,
                ..RawInput::default()
            },
            |ui| {
                ui.ctx().input_mut(|i| {
                    out.0 = read(i, cx);
                    out.1 = i
                        .events
                        .iter()
                        .filter(|e| matches!(e, Event::Key { .. }))
                        .count();
                });
            },
        )
        .drop_without_applying_deltas();
        out
    }

    const MAC: KeyContext = KeyContext {
        mac: true,
        alt_arrows: true,
        list_keys: true,
        direction_keys: true,
    };
    const WIN: KeyContext = KeyContext { mac: false, ..MAC };
    const CMD: Modifiers = Modifiers::MAC_CMD.plus(Modifiers::COMMAND);

    #[test]
    fn brackets_navigate_on_mac() {
        // US layout.
        let (k, left) = run(
            vec![key(Key::OpenBracket, Some(Key::OpenBracket), CMD)],
            MAC,
        );
        assert!(k.back && !k.forward && left == 0);
        // Latin American: `[` is Option+key, so it arrives with Alt.
        let (k, _) = run(
            vec![key(
                Key::CloseBracket,
                Some(Key::Quote),
                CMD.plus(Modifiers::ALT),
            )],
            MAC,
        );
        assert!(k.forward);
        // The key at the US `]` position is `+` on Spanish layouts: Cmd++ is a zoom, not
        // forward.
        let (k, left) = run(vec![key(Key::Plus, Some(Key::CloseBracket), CMD)], MAC);
        assert!(!k.forward && k.zoom == Some(Zoom::In) && left == 0);
        // Not on Windows (Ctrl+[ is no shortcut there).
        let (k, left) = run(
            vec![key(
                Key::OpenBracket,
                Some(Key::OpenBracket),
                Modifiers::COMMAND,
            )],
            WIN,
        );
        assert!(!k.back && left == 1);
    }

    #[test]
    fn alt_arrows_follow_the_context() {
        let ev = || vec![key(Key::ArrowLeft, None, Modifiers::ALT)];
        assert!(run(ev(), MAC).0.back);
        let busy = KeyContext {
            alt_arrows: false,
            ..MAC
        };
        let (k, left) = run(ev(), busy);
        assert!(!k.back && left == 1, "left to the text box");
        // Alt+Shift+← is "select by word": never navigation.
        let (k, _) = run(
            vec![key(
                Key::ArrowRight,
                None,
                Modifiers::ALT.plus(Modifiers::SHIFT),
            )],
            WIN,
        );
        assert!(!k.forward);
    }

    #[test]
    fn alt_arrow_rule() {
        assert!(alt_arrows_navigate(false, true, "casa", Some((2, 2))));
        assert!(alt_arrows_navigate(true, false, "casa", Some((2, 2))));
        assert!(alt_arrows_navigate(true, true, "", None));
        assert!(alt_arrows_navigate(true, true, "año", Some((3, 0))));
        assert!(alt_arrows_navigate(true, true, "año", Some((0, 3))));
        assert!(!alt_arrows_navigate(true, true, "año", Some((1, 3))));
        assert!(!alt_arrows_navigate(true, true, "año", Some((3, 3))));
        assert!(!alt_arrows_navigate(true, true, "año", None));
    }

    #[test]
    fn zoom_keys_on_several_layouts() {
        let z = |events| run(events, MAC).0.zoom;
        // US: Cmd+= and Cmd+Shift+= (`+`).
        assert_eq!(
            z(vec![key(Key::Equals, Some(Key::Equals), CMD)]),
            Some(Zoom::In)
        );
        assert_eq!(
            z(vec![key(
                Key::Plus,
                Some(Key::Equals),
                CMD.plus(Modifiers::SHIFT)
            )]),
            Some(Zoom::In)
        );
        // Spanish / Latin American: a base `+` key; numpad +.
        assert_eq!(
            z(vec![key(Key::Plus, Some(Key::CloseBracket), CMD)]),
            Some(Zoom::In)
        );
        assert_eq!(
            z(vec![key(Key::Minus, Some(Key::Slash), CMD)]),
            Some(Zoom::Out)
        );
        assert_eq!(
            z(vec![key(Key::Num0, Some(Key::Num0), CMD)]),
            Some(Zoom::Reset)
        );
        // Ctrl on Windows; plain `+` is text, not a zoom.
        let (k, _) = run(vec![key(Key::Plus, None, Modifiers::COMMAND)], WIN);
        assert_eq!(k.zoom, Some(Zoom::In));
        assert_eq!(z(vec![key(Key::Plus, None, Modifiers::NONE)]), None);
        // In and out in one frame cancel out.
        assert_eq!(
            z(vec![key(Key::Plus, None, CMD), key(Key::Minus, None, CMD),]),
            None
        );
    }

    #[test]
    fn list_keys_only_when_asked() {
        let ev = || {
            vec![
                key(Key::ArrowDown, None, Modifiers::NONE),
                key(Key::ArrowDown, None, Modifiers::NONE),
                key(Key::ArrowUp, None, Modifiers::NONE),
                key(Key::Enter, None, Modifiers::NONE),
                // Shift+↓ selects text in the search box: left alone.
                key(Key::ArrowDown, None, Modifiers::SHIFT),
            ]
        };
        let (k, left) = run(ev(), WIN);
        assert_eq!((k.move_by, k.enter, left), (1, true, 1));
        let off = KeyContext {
            list_keys: false,
            ..WIN
        };
        let (k, left) = run(ev(), off);
        assert_eq!((k.move_by, k.enter, left), (0, false, 5));
    }

    #[test]
    fn cmd_shift_arrows_switch_direction() {
        let right = |m| vec![key(Key::ArrowRight, None, m)];
        let left = |m| vec![key(Key::ArrowLeft, None, m)];
        let mac = CMD.plus(Modifiers::SHIFT);
        let win = Modifiers::COMMAND
            .plus(Modifiers::CTRL)
            .plus(Modifiers::SHIFT);
        let switched = |by| Keys {
            direction_by: by,
            ..Keys::default()
        };
        assert_eq!(run(right(mac), MAC), (switched(1), 0));
        assert_eq!(run(left(mac), MAC), (switched(-1), 0));
        assert_eq!(run(right(win), WIN), (switched(1), 0));
        assert_eq!(run(left(win), WIN), (switched(-1), 0));
        // Left to the text edit: without Shift (cursor moves), with Alt, Ctrl+Shift on
        // macOS, Cmd (Super) off macOS.
        for (m, cx) in [
            (CMD, MAC),
            (Modifiers::COMMAND.plus(Modifiers::CTRL), WIN),
            (mac.plus(Modifiers::ALT), MAC),
            (Modifiers::CTRL.plus(Modifiers::SHIFT), MAC),
            (Modifiers::MAC_CMD.plus(Modifiers::SHIFT), WIN),
        ] {
            assert_eq!(run(right(m), cx), (Keys::default(), 1), "{m:?}");
        }
        // Off the main screen.
        let off = KeyContext {
            direction_keys: false,
            ..MAC
        };
        assert_eq!(run(right(mac), off), (Keys::default(), 1));
        // Presses in one frame add up.
        let three = vec![
            key(Key::ArrowRight, None, mac),
            key(Key::ArrowRight, None, mac),
            key(Key::ArrowLeft, None, mac),
        ];
        assert_eq!(run(three, MAC).0.direction_by, 1);
    }

    #[test]
    fn focus_and_copy() {
        let (k, _) = run(vec![key(Key::L, Some(Key::L), CMD)], MAC);
        assert!(k.focus_search && !k.copy);
        let (k, _) = run(
            vec![key(
                Key::C,
                Some(Key::C),
                Modifiers::COMMAND.plus(Modifiers::SHIFT),
            )],
            WIN,
        );
        assert!(k.copy);
        let (k, left) = run(vec![key(Key::L, None, Modifiers::NONE)], WIN);
        assert!(!k.focus_search && left == 1);
    }

    #[test]
    fn stepping_a_selection() {
        assert_eq!(step(None, 0, 1), None);
        assert_eq!(step(None, 3, 1), Some(0));
        assert_eq!(step(None, 3, -1), Some(2));
        assert_eq!(step(None, 3, 0), None);
        assert_eq!(step(Some(0), 3, -1), Some(0));
        assert_eq!(step(Some(1), 3, 1), Some(2));
        assert_eq!(step(Some(2), 3, 5), Some(2));
        assert_eq!(step(Some(9), 3, 0), Some(2));
    }

    #[test]
    fn scrolling_into_view() {
        assert_eq!(scroll_into_view(0.0, 100.0, 10.0, 30.0), None);
        assert_eq!(scroll_into_view(50.0, 100.0, 10.0, 30.0), Some(10.0));
        assert_eq!(scroll_into_view(0.0, 100.0, 90.0, 130.0), Some(30.0));
        assert_eq!(scroll_into_view(0.0, 10.0, 0.0, 30.0), None);
    }

    #[test]
    fn captured_combinations() {
        let alt_cmd = Modifiers::ALT.plus(Modifiers::MAC_CMD);
        // Option+D on macOS has the logical key `∂` (no egui key): the physical key decides.
        assert_eq!(
            combo_string(Key::D, Some(Key::D), alt_cmd).as_deref(),
            Some("Alt+Super+D")
        );
        assert_eq!(
            combo_string(Key::Q, Some(Key::A), Modifiers::CTRL).as_deref(),
            Some("Ctrl+A")
        );
        assert_eq!(
            combo_string(Key::F12, None, Modifiers::CTRL.plus(Modifiers::SHIFT)).as_deref(),
            Some("Ctrl+Shift+F12")
        );
        assert_eq!(
            combo_string(Key::Num7, None, Modifiers::ALT).as_deref(),
            Some("Alt+7")
        );
        assert_eq!(combo_string(Key::Escape, None, Modifiers::CTRL), None);
        assert_eq!(combo_string(Key::F20, None, Modifiers::CTRL), None);
        assert_eq!(combo_string(Key::ArrowUp, None, Modifiers::CTRL), None);
    }
}
