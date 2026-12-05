//! egui/eframe GUI. Implemented from checkpoint 4; this is a placeholder window.

fn main() -> eframe::Result {
    eframe::run_native(
        "makis-opendict",
        eframe::NativeOptions::default(),
        Box::new(|_cc| Ok(Box::new(App))),
    )
}

struct App;

impl eframe::App for App {
    fn ui(&mut self, ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        ui.label("makis-opendict: GUI not implemented yet");
    }
}
