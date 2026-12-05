//! Test helper: small `dict.db`s imported from the generated fixtures (as in dict-cli's
//! golden tests).

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use dict_core::Dict;

/// A temp dir removed on drop (a bin crate has no `CARGO_TARGET_TMPDIR`).
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Imports `kaikki_lines` plus the OEWN fixture corpus into a fresh `dict.db` in a temp dir
/// named after `name` (unique per test).
pub fn dict_from(name: &str, kaikki_lines: Vec<String>) -> (TempDir, Dict) {
    let dir = TempDir::new(name);
    // File names come from the embedded `data/sources.toml`, not hardcoded copies.
    let file = |id| dir.0.join(importer::sources::source(id).file);
    fixtures::kaikki::write_jsonl_gz(kaikki_lines, &file(importer::sources::KAIKKI_ID)).unwrap();
    fixtures::wordnet::write_xml_gz(
        &fixtures::wordnet::oewn_corpus(),
        &file(importer::sources::OEWN_ID),
    )
    .unwrap();
    let o = importer::ImportOptions {
        data_dir: dir.0.clone(),
        out: dir.0.join("dict.db"),
        built_at: None,
    };
    importer::import(&o, &mut |_| {}, &AtomicBool::new(false)).unwrap();
    let d = Dict::open(&o.out).unwrap();
    (dir, d)
}

/// The full fixture DB.
pub fn fixture_dict(name: &str) -> (TempDir, Dict) {
    dict_from(name, fixtures::kaikki::fixture_lines(None))
}

/// Runs `f` for a few headless egui frames and clicks the primary button at `offset` from
/// the top-left of the ui `f` gets (move, press and release in separate frames, as a real
/// mouse does). Returns what `f` returned in the frame of the release.
pub fn click_at<R>(offset: eframe::egui::Vec2, mut f: impl FnMut(&mut eframe::egui::Ui) -> R) -> R {
    use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
    let ctx = Context::default();
    let input = |events: Vec<Event>| RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
        events,
        ..RawInput::default()
    };
    let mut origin = Pos2::ZERO;
    let mut out = None;
    ctx.run_ui(input(Vec::new()), |ui| {
        origin = ui.max_rect().min;
        f(ui);
    })
    .drop_without_applying_deltas();
    let pos = origin + offset;
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    for events in [
        vec![Event::PointerMoved(pos)],
        vec![button(true)],
        vec![button(false)],
    ] {
        ctx.run_ui(input(events), |ui| out = Some(f(ui)))
            .drop_without_applying_deltas();
    }
    out.unwrap()
}
