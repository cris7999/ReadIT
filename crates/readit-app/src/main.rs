//! ReadIT desktop viewer: `readit-app [file.pdf]`.

// Without this, Windows opens a console next to the window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod command;
mod dialogs;
mod drawings;
mod guide;
mod icon;
mod layout;
mod open_file;
mod photo;
mod search;
mod selection;
mod signing;
mod stamp;
#[cfg(test)]
mod test_file;
mod theme;
mod view;
mod viewer;
mod waiting;
mod worker;

use std::path::PathBuf;

use eframe::egui;
use viewer::Viewer;

fn main() -> eframe::Result {
    let path = std::env::args_os().nth(1).map(PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ReadIT")
            .with_inner_size([1000.0, 800.0])
            .with_min_inner_size([660.0, 360.0]),
        ..Default::default()
    };
    eframe::run_native(
        "ReadIT",
        options,
        Box::new(|creation| {
            let ctx = &creation.egui_ctx;
            theme::apply(ctx);
            // These keys change the zoom of the document, not of the window.
            ctx.options_mut(|options| options.zoom_with_keyboard = false);
            let mut viewer = Viewer::default();
            if let Some(path) = path {
                viewer.open(path, ctx);
            }
            Ok(Box::new(App(viewer)))
        }),
    )
}

struct App(Viewer);

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.0.show(ui);
    }
}
