//! The Settings screen: theme, font (applied at once, no restart), text size, the dictionary
//! in use with "Update database…" (checkpoint 7) and the global hotkey. It only draws and
//! reports what the user asked for ([`Action`]); the app applies it (`App::apply`).

use eframe::egui::{self, Event, RichText, Ui, UiBuilder, WidgetInfo, accesskit};

use crate::fonts::{self, Font, Sizes, Zoom};
use crate::keys::combo_string;
use crate::theme::ThemeChoice;

/// What the user changed.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Theme(ThemeChoice),
    Font(&'static str),
    Zoom(Zoom),
    /// Register this hotkey string (from the text field or a captured combination).
    Hotkey(String),
    /// Back to the platform default.
    HotkeyDefault,
    /// "Update database…": open the confirmation dialog.
    UpdateDatabase,
}

/// The hotkey editor's state.
#[derive(Debug, Default)]
pub struct HotkeyEditor {
    /// The text field.
    pub edit: String,
    /// Waiting for a key combination ("Record").
    pub capturing: bool,
    /// The result of the last change: `Ok(text)` or `Err(text)`, shown inline.
    pub message: Option<Result<String, String>>,
}

/// What the screen shows.
pub struct View<'a> {
    pub theme: ThemeChoice,
    pub font: &'static Font,
    pub sizes: Sizes,
    pub ppp: f32,
    /// The registered hotkey; `None` if none is registered.
    pub hotkey: Option<String>,
    /// The platform default, as text.
    pub hotkey_default: String,
    /// False in bench mode: no hotkey is ever registered there.
    pub hotkey_enabled: bool,
    pub editor: &'a mut HotkeyEditor,
    /// The dictionary in use: (label, value) rows (`crate::about::dictionary_rows`).
    pub dictionary: &'a [(&'static str, String)],
    /// An update is running: the button is off.
    pub update_busy: bool,
}

/// A sample with the characters the fonts must cover (Spanish, IPA).
const SAMPLE: &str = "¿Qué tal? año, pingüino · [ˈpeɾo] [ɲ ʎ β θ ð]";

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(10.0);
    ui.label(
        RichText::new(text)
            .strong()
            .color(ui.visuals().hyperlink_color),
    );
    ui.separator();
}

/// While capturing: the first key press with Ctrl, Alt or Cmd/Super becomes the new
/// combination; Esc cancels. Every key event is consumed, so nothing else reacts to it.
fn capture(ui: &mut Ui, editor: &mut HotkeyEditor) -> Option<Action> {
    let mut out = None;
    ui.input_mut(|i| {
        for e in &i.events {
            if let Event::Key {
                key,
                physical_key,
                pressed: true,
                modifiers: m,
                ..
            } = e
            {
                if *key == egui::Key::Escape {
                    editor.capturing = false;
                    break;
                }
                if !(m.ctrl || m.alt || m.mac_cmd) {
                    continue;
                }
                match combo_string(*key, *physical_key, *m) {
                    Some(s) => {
                        editor.capturing = false;
                        editor.edit = s.clone();
                        out = Some(Action::Hotkey(s));
                        break;
                    }
                    None => {
                        editor.message =
                            Some(Err("Use a letter, a digit or F1–F12 with it.".to_owned()));
                    }
                }
            }
        }
        i.events
            .retain(|e| !matches!(e, Event::Key { .. } | Event::Text(_)));
    });
    out
}

/// Draws the screen; returns what the user changed.
pub fn show(ui: &mut Ui, v: View<'_>) -> Option<Action> {
    let mut action = None;
    if v.editor.capturing {
        action = capture(ui, v.editor);
    }
    egui::ScrollArea::vertical()
        .id_salt("settings")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.scope_builder(
                UiBuilder::new()
                    .accessibility_label("Settings")
                    .accessibility_role(accesskit::Role::Group),
                |ui| {
                    if let Some(a) = body(ui, v) {
                        action = Some(a);
                    }
                },
            );
        });
    action
}

fn body(ui: &mut Ui, v: View<'_>) -> Option<Action> {
    let mut action = None;
    ui.heading("Settings");

    heading(ui, "Theme");
    ui.scope_builder(
        UiBuilder::new()
            .accessibility_label("Theme")
            .accessibility_role(accesskit::Role::RadioGroup),
        |ui| {
            ui.horizontal(|ui| {
                for t in ThemeChoice::ALL {
                    if ui.radio(v.theme == t, t.label()).clicked() && v.theme != t {
                        action = Some(Action::Theme(t));
                    }
                }
            });
        },
    );

    heading(ui, "Font");
    ui.scope_builder(
        UiBuilder::new()
            .accessibility_label("Font")
            .accessibility_role(accesskit::Role::RadioGroup),
        |ui| {
            for f in &fonts::FONTS {
                let kind = match f.grid {
                    Some(g) => format!("pixel font, {g} px grid"),
                    None => "outline font".to_owned(),
                };
                let on = v.font.key == f.key;
                let r = ui.radio(on, format!("{} ({kind})", f.name));
                if r.clicked() && !on {
                    action = Some(Action::Font(f.key));
                }
            }
        },
    );
    ui.add_space(4.0);
    ui.label(RichText::new(SAMPLE).strong());

    heading(ui, "Text size");
    ui.horizontal(|ui| {
        let minus = ui.button(" − ").on_hover_text("Smaller (Cmd/Ctrl −)");
        minus.widget_info(|| WidgetInfo::labeled(accesskit::Role::Button, true, "Smaller text"));
        let px = v.sizes.body * v.ppp;
        let size = ui.label(match v.font.grid {
            Some(g) => format!(
                "{:.1} pt = {px:.0} px ({}× the grid)",
                v.sizes.body,
                (px / g).round()
            ),
            None => format!("{:.0} pt", v.sizes.body),
        });
        size.widget_info(|| {
            WidgetInfo::labeled(
                accesskit::Role::Label,
                true,
                format!("Text size {:.1} points", v.sizes.body),
            )
        });
        let plus = ui.button(" + ").on_hover_text("Bigger (Cmd/Ctrl +)");
        plus.widget_info(|| WidgetInfo::labeled(accesskit::Role::Button, true, "Bigger text"));
        let reset = ui
            .button("Default")
            .on_hover_text("Default size (Cmd/Ctrl 0)");
        reset.widget_info(|| {
            WidgetInfo::labeled(accesskit::Role::Button, true, "Default text size")
        });
        if minus.clicked() {
            action = Some(Action::Zoom(Zoom::Out));
        }
        if plus.clicked() {
            action = Some(Action::Zoom(Zoom::In));
        }
        if reset.clicked() {
            action = Some(Action::Zoom(Zoom::Reset));
        }
    });
    if v.font.grid.is_some() {
        ui.weak("Pixel fonts change size in whole steps of their grid, so they stay sharp.");
    }

    heading(ui, "Dictionary");
    if v.dictionary.is_empty() {
        ui.weak("No dictionary is open.");
    } else {
        egui::Grid::new("dictionary_rows")
            .num_columns(2)
            .show(ui, |ui| {
                for (label, value) in v.dictionary {
                    ui.weak(*label);
                    ui.add(egui::Label::new(value.as_str()).wrap());
                    ui.end_row();
                }
            });
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let b = ui
            .add_enabled(!v.update_busy, egui::Button::new("Update database…"))
            .on_hover_text("Download the latest data and rebuild the dictionary (asks first)");
        b.widget_info(|| {
            WidgetInfo::labeled(accesskit::Role::Button, !v.update_busy, "Update database")
        });
        if b.clicked() {
            action = Some(Action::UpdateDatabase);
        }
        if v.update_busy {
            ui.weak("An update is running (see the bar at the bottom).");
        }
    });
    ui.weak("Downloads fresh data and rebuilds the dictionary. The only time the app goes online.");

    heading(ui, "Global hotkey");
    ui.label("Shows the app and puts the cursor in the search box, from any app.");
    if !v.hotkey_enabled {
        ui.weak("Off in bench mode.");
        return action;
    }
    ui.horizontal(|ui| {
        ui.label("Current:");
        match &v.hotkey {
            Some(h) => ui.label(RichText::new(h).strong()),
            None => ui.weak("none registered"),
        };
    });
    ui.horizontal(|ui| {
        let label = ui.label("New:");
        let edit = ui
            .add(
                egui::TextEdit::singleline(&mut v.editor.edit)
                    .hint_text(&v.hotkey_default)
                    .desired_width(180.0),
            )
            .labelled_by(label.id);
        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let apply = ui.button("Apply");
        apply.widget_info(|| WidgetInfo::labeled(accesskit::Role::Button, true, "Apply hotkey"));
        if (apply.clicked() || enter) && !v.editor.edit.trim().is_empty() {
            action = Some(Action::Hotkey(v.editor.edit.trim().to_owned()));
        }
        let record_text = if v.editor.capturing {
            "Press a combination… (Esc cancels)"
        } else {
            "Record"
        };
        let record = ui
            .add(egui::Button::new(record_text).selected(v.editor.capturing))
            .on_hover_text("Press the new key combination");
        record.widget_info(|| {
            WidgetInfo::selected(
                accesskit::Role::CheckBox,
                true,
                v.editor.capturing,
                "Record a new hotkey",
            )
        });
        if record.clicked() {
            v.editor.capturing = !v.editor.capturing;
            v.editor.message = None;
        }
        let default = ui.button("Default");
        default
            .widget_info(|| WidgetInfo::labeled(accesskit::Role::Button, true, "Default hotkey"));
        if default.clicked() {
            action = Some(Action::HotkeyDefault);
        }
    });
    ui.weak(format!(
        "Default: {}. Modifiers Ctrl, Alt, Shift, Super (Cmd / Win) and one of A–Z, 0–9, F1–F12; \
         at least one of Ctrl, Alt, Super.",
        v.hotkey_default
    ));
    match &v.editor.message {
        Some(Ok(m)) => {
            ui.label(m.as_str());
        }
        Some(Err(m)) => {
            ui.colored_label(ui.visuals().error_fg_color, m.as_str());
        }
        None => {}
    }
    action
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Context, Key, Modifiers, RawInput};

    use super::*;

    fn frame(ctx: &Context, events: Vec<Event>, editor: &mut HotkeyEditor) -> Option<Action> {
        let mut out = None;
        ctx.run_ui(
            RawInput {
                events,
                ..RawInput::default()
            },
            |ui| {
                out = show(
                    ui,
                    View {
                        theme: ThemeChoice::System,
                        font: fonts::by_key("fixedsys"),
                        sizes: fonts::by_key("fixedsys").sizes(16.0, 1.25),
                        ppp: 1.25,
                        hotkey: Some("Alt+Super+D".into()),
                        hotkey_default: "Alt+Super+D".into(),
                        hotkey_enabled: true,
                        editor,
                        dictionary: &[("File", "/x/dict.db".into())],
                        update_busy: false,
                    },
                )
            },
        )
        .drop_without_applying_deltas();
        out
    }

    fn press(key: Key, physical: Option<Key>, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: physical,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn recording_a_combination() {
        let ctx = Context::default();
        let mut ed = HotkeyEditor {
            capturing: true,
            ..HotkeyEditor::default()
        };
        // A plain letter is not a combination: still waiting.
        assert_eq!(
            frame(
                &ctx,
                vec![press(Key::K, Some(Key::K), Modifiers::NONE)],
                &mut ed
            ),
            None
        );
        assert!(ed.capturing);
        let a = frame(
            &ctx,
            vec![press(
                Key::K,
                Some(Key::K),
                Modifiers::CTRL.plus(Modifiers::SHIFT),
            )],
            &mut ed,
        );
        assert_eq!(a, Some(Action::Hotkey("Ctrl+Shift+K".into())));
        assert!(!ed.capturing);
        assert_eq!(ed.edit, "Ctrl+Shift+K");

        // Esc cancels.
        ed.capturing = true;
        assert_eq!(
            frame(
                &ctx,
                vec![press(Key::Escape, None, Modifiers::NONE)],
                &mut ed
            ),
            None
        );
        assert!(!ed.capturing);
    }

    #[test]
    fn the_screen_draws_and_shows_errors() {
        let ctx = Context::default();
        let mut ed = HotkeyEditor {
            message: Some(Err("taken".into())),
            ..HotkeyEditor::default()
        };
        for _ in 0..2 {
            assert_eq!(frame(&ctx, Vec::new(), &mut ed), None);
        }
    }
}
