// Kurator — a native collection manager for anime, TV shows and movies.
// No downloading, no web UI, and no automatic renaming: every rename is previewed
// and applied explicitly by the user.

mod app;
mod audio;
mod metadata;
mod model;
mod parse;
mod persist;
#[cfg(test)]
mod pipeline_tests;
mod rename;
mod scan;
mod ui_cleanup;
mod ui_collection;
mod ui_common;
mod ui_library;
mod ui_rename;
mod ui_settings;

use std::path::PathBuf;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Kurator")
            .with_app_id("kurator")
            .with_inner_size([1380.0, 880.0])
            .with_min_inner_size([1040.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Kurator",
        options,
        Box::new(|cc| {
            let mut app = app::KuratorApp::new(cc);
            // Optional convenience: `kurator /path/to/library` adds that folder on launch.
            if let Some(arg) = std::env::args().nth(1) {
                let path = PathBuf::from(&arg);
                if path.is_dir() && !app.lib.roots.iter().any(|r| r == &path) {
                    app.lib.add_root(path);
                    app.start_scan(&cc.egui_ctx);
                }
            }
            Ok(Box::new(app))
        }),
    )
}
