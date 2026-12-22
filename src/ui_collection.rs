//! Collection tab: statistics, report export and a text preview of the whole library.

use crate::app::{BrowserTarget, KuratorApp};
use crate::model::human_size;
use crate::persist;
use crate::ui_common::*;
use eframe::egui;
use std::path::PathBuf;

impl KuratorApp {
    pub fn ui_collection(&mut self, ui: &mut egui::Ui) {
        let report = persist::build_report(&self.lib);
        let ctx = ui.ctx().clone();
        let mut browse = false;
        let mut export = false;
        let mut copy = false;

        let shows = self.lib.shows.iter().filter(|s| !s.ignored && !s.missing).count();
        let ignored_count = self.lib.shows.iter().filter(|s| s.ignored).count();
        let offline_count = self.lib.shows.iter().filter(|s| !s.ignored && s.missing).count();
        let matched = self
            .lib
            .shows
            .iter()
            .filter(|s| !s.ignored && !s.missing && s.matched.is_some())
            .count();
        let files = self
            .lib
            .shows
            .iter()
            .filter(|s| !s.ignored && !s.missing)
            .map(|s| s.files.len())
            .sum::<usize>();
        let size = self
            .lib
            .shows
            .iter()
            .filter(|s| !s.ignored && !s.missing)
            .map(|s| s.total_size())
            .sum::<u64>();
        let missing: usize = self
            .lib
            .shows
            .iter()
            .filter(|s| !s.ignored && !s.missing)
            .map(|s| s.missing_episodes().len())
            .sum();
        let unmatched: Vec<String> = self
            .lib
            .shows
            .iter()
            .filter(|s| !s.ignored && !s.missing && s.matched.is_none())
            .map(|s| s.display_name().to_string())
            .collect();

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt("collection_scroll")
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(1250.0));
                ui.label(egui::RichText::new("Collection").size(24.0).strong().color(TEXT));
                ui.add_space(2.0);
                muted(ui, "What you have, what is missing, and a report you can save or share.");
                ui.add_space(10.0);

                ui.columns(4, |cols| {
                    stat_card(&mut cols[0], &shows.to_string(), "shows & movies", TEXT);
                    stat_card(&mut cols[1], &format!("{matched} / {shows}"), "matched to metadata", OK);
                    stat_card(&mut cols[2], &files.to_string(), "files on disk", ACCENT);
                    stat_card(&mut cols[3], &human_size(size), "total size", egui::Color32::from_rgb(0xc9, 0x92, 0xf2));
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    pill(
                        ui,
                        &format!("{missing} metadata episode(s) missing across matched shows"),
                        if missing == 0 { OK } else { WARN },
                    );
                    if !unmatched.is_empty() {
                        pill(ui, &format!("{} unmatched: {}", unmatched.len(), unmatched.join(", ")), WARN);
                    }
                    if offline_count > 0 {
                        pill(ui, &format!("{offline_count} offline show(s) kept"), MUTED);
                    }
                    if ignored_count > 0 {
                        pill(ui, &format!("{ignored_count} ignored folder(s)"), MUTED);
                    }
                });
                ui.add_space(10.0);

                card(ui, |ui| {
                    section_label(ui, "Export report");
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Save to").size(12.5).color(MUTED));
                        let w = (ui.available_width() - 215.0).max(180.0);
                        ui.add(
                            egui::TextEdit::singleline(&mut self.export_path)
                                .desired_width(w)
                                .font(egui::TextStyle::Monospace),
                        );
                        if ghost_button(ui, "Browse…").clicked() {
                            browse = true;
                        }
                        if primary_button(ui, "Export report").clicked() {
                            export = true;
                        }
                    });
                    ui.add_space(2.0);
                    muted(
                        ui,
                        "Plain-text report: every show, the episodes you have, missing episodes, file sizes and current file names.",
                    );
                });
                ui.add_space(10.0);

                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        section_label(ui, "Report preview");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ghost_button(ui, "Copy to clipboard").clicked() {
                                copy = true;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    egui::Frame::new()
                        .fill(egui::Color32::from_rgb(0x11, 0x13, 0x19))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            egui::ScrollArea::both()
                                .id_salt("report_scroll")
                                .max_height(460.0)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&report).monospace().size(12.0).color(TEXT),
                                        )
                                        .selectable(true),
                                    );
                                });
                        });
                });
                ui.add_space(16.0);
            });

        if browse {
            self.open_browser(BrowserTarget::ExportDir);
        }
        if export {
            let raw = self.export_path.trim().to_string();
            if raw.is_empty() {
                self.set_error("Choose a file path for the report first.");
            } else {
                let path = PathBuf::from(&raw);
                let path = if path.is_dir() {
                    path.join("collection-report.txt")
                } else {
                    path
                };
                match persist::export_report(&self.lib, &path) {
                    Ok(p) => {
                        self.export_path = p.display().to_string();
                        self.set_ok(format!("Report exported to {}", p.display()));
                    }
                    Err(e) => self.set_error(e),
                }
            }
        }
        if copy {
            ctx.copy_text(report);
            self.set_ok("Report copied to the clipboard.");
        }
    }
}
