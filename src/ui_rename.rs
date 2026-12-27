//! Rename Preview tab: review old -> new names, toggle individual changes,
//! apply or undo. Audio-track cleanup lives on its own Cleanup tab.

use crate::app::{KuratorApp, PlanScope};
use crate::model::Id;
use crate::rename::OpKind;
use crate::ui_common::*;
use eframe::egui;

impl KuratorApp {
    pub fn ui_rename(&mut self, ui: &mut egui::Ui) {
        let mut build_clicked = false;
        let prev_scope = self.plan_scope;
        let prev_selected = self.selected;
        let mut select_all = false;
        let mut select_none = false;
        let mut apply_clicked = false;
        let mut undo_clicked = false;

        card(ui, |ui| {
            ui.horizontal(|ui| {
                section_label(ui, "Rename preview");
                ui.label(
                    egui::RichText::new("· review every old → new name before anything touches your disk")
                        .size(12.5)
                        .color(MUTED),
                );
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new("Scope").size(12.5).color(MUTED));
                ui.radio_value(&mut self.plan_scope, PlanScope::Show, "This show only")
                    .on_hover_text("Preview renames for the show selected in the sidebar");
                ui.radio_value(&mut self.plan_scope, PlanScope::Uncleaned, "All uncleaned shows")
                    .on_hover_text("Every show that still has files to rename - skips shows already clean");
                ui.radio_value(&mut self.plan_scope, PlanScope::All, "All shows");
                ui.add_space(10.0);
                if primary_button(ui, "Build preview").clicked() {
                    build_clicked = true;
                }
                if self.plan_built && self.plan_dirty {
                    pill(ui, "Library changed — rebuild preview", WARN);
                }
            });
            if self.plan_scope == PlanScope::Show {
                let selected_name = self
                    .selected
                    .and_then(|id| self.lib.show(id))
                    .map(|s| s.display_name().to_string());
                match selected_name {
                    Some(name) => muted(ui, &format!("Show: {name}")),
                    None => muted(ui, "Show: none selected - pick a show in the sidebar or choose another scope."),
                }
            }
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(
                    "Kurator never renames files on its own. A preview is built from the current matches, numbers and templates. Nothing changes until you press Apply.",
                )
                .size(12.5)
                .color(MUTED),
            );
        });
        ui.add_space(10.0);

        if prev_scope != self.plan_scope
            || (self.plan_scope == PlanScope::Show && prev_selected != self.selected)
        {
            self.plan_dirty = true;
        }
        if build_clicked {
            self.build_preview();
        }

        let mut undo_clicked_empty = false;
        if !self.plan_built {
            card(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(28.0);
                    ui.label(egui::RichText::new("No preview yet").size(19.0).strong().color(TEXT));
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(
                            "Press \"Build preview\" above (or \"Rename this show…\" on the Library tab) to see what the cleaned-up names would look like.\nMatch shows and fill in any missing episode numbers first for the best result.",
                        )
                        .size(13.5)
                        .color(MUTED),
                    );
                    ui.add_space(16.0);
                    ui.label(
                        egui::RichText::new("Renaming order:  Show folder  ›  Season folder  ›  Show - S01E02 - Episode Title.mkv  (+ subtitles)")
                            .size(12.5)
                            .color(MUTED),
                    );
                    if let Some(last) = self.lib.undo.last() {
                        ui.add_space(18.0);
                        if ghost_button(ui, &format!("Undo last batch ({} file(s))", last.ops.len())).clicked() {
                            undo_clicked_empty = true;
                        }
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(format!("{}  ·  {}", last.time, last.label))
                                .size(12.0)
                                .color(MUTED),
                        );
                    }
                    ui.add_space(28.0);
                });
            });
            if undo_clicked_empty {
                self.undo_last();
            }
            return;
        }

        let total = self.plan.ops.len();
        let selected = self.plan.selectable_count();
        let conflicts = self.plan.ops.iter().filter(|o| o.conflict.is_some()).count();
        let skipped = self.plan.skipped.len();
        let busy = self.busy > 0;

        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(format!("{selected} of {total} rename(s) selected"))
                        .size(15.0)
                        .strong()
                        .color(TEXT),
                );
                if conflicts > 0 {
                    pill(ui, &format!("{conflicts} conflict(s) excluded"), ERR);
                }
                if skipped > 0 {
                    pill(ui, &format!("{skipped} skipped"), WARN);
                }
                let undo_available = !self.lib.undo.is_empty();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            selected > 0 && !busy,
                            egui::Button::new(
                                egui::RichText::new(format!("Apply {selected} rename(s)…"))
                                    .color(DARK_TEXT)
                                    .strong()
                                    .size(14.0),
                            )
                            .fill(ACCENT)
                            .corner_radius(egui::CornerRadius::same(8)),
                        )
                        .on_hover_text("Applies the selected renames on disk. You will be asked to confirm.")
                        .clicked()
                    {
                        apply_clicked = true;
                    }
                    if ghost_button(ui, "Select none").clicked() {
                        select_none = true;
                    }
                    if ghost_button(ui, "Select all").clicked() {
                        select_all = true;
                    }
                    if undo_available {
                        if ghost_button(ui, &format!("Undo last batch ({})", self.lib.undo.len())).clicked() {
                            undo_clicked = true;
                        }
                    }
                });
            });
        });
        ui.add_space(8.0);

        if total == 0 {
            card(ui, |ui| {
                ui.label(
                    egui::RichText::new("✓ Nothing to rename — every file already matches the templates.")
                        .size(14.5)
                        .color(OK),
                );
                ui.add_space(4.0);
                muted(
                    ui,
                    "Change the templates in Settings, fix numbering on the Library tab, or match the show to metadata to get episode titles.",
                );
            });
        } else {
            let mut toggles: Vec<(usize, bool)> = Vec::new();
            let mut show_order: Vec<Id> = Vec::new();
            for op in &self.plan.ops {
                if !show_order.contains(&op.show_id) {
                    show_order.push(op.show_id);
                }
            }
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for show_id in &show_order {
                        let root = self
                            .lib
                            .show(*show_id)
                            .map(|s| s.root.clone())
                            .unwrap_or_default();
                        let show_name = self
                            .plan
                            .ops
                            .iter()
                            .find(|o| o.show_id == *show_id)
                            .map(|o| o.show_name.clone())
                            .unwrap_or_default();
                        card(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(
                                egui::RichText::new(&show_name).size(15.0).strong().color(TEXT),
                            );
                        });
                        ui.add_space(4.0);

                        for (i, op) in self
                            .plan
                            .ops
                            .iter()
                            .enumerate()
                            .filter(|(_, o)| o.show_id == *show_id)
                        {
                            let from_disp = op
                                .from
                                .strip_prefix(&root)
                                .unwrap_or(op.from.as_path())
                                .display()
                                .to_string();
                            let to_disp = op
                                .to
                                .strip_prefix(&root)
                                .unwrap_or(op.to.as_path())
                                .display()
                                .to_string();

                            let has_conflict = op.conflict.is_some();
                            let mut sel = op.selected && !has_conflict;
                            let disabled = has_conflict;
                            let row_fill = if has_conflict {
                                with_alpha(ERR, 14)
                            } else if sel {
                                with_alpha(ACCENT, 16)
                            } else {
                                with_alpha(CARD, 140)
                            };
                            egui::Frame::new()
                                .fill(row_fill)
                                .corner_radius(egui::CornerRadius::same(8))
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        let cb = ui.add_enabled(!disabled, egui::Checkbox::without_text(&mut sel));
                                        if cb.changed() {
                                            toggles.push((i, sel));
                                        }
                                        let avail = ui.available_width();
                                        let col_w = ((avail - 54.0) / 2.0).max(150.0);

                                        // Old name
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(col_w, 24.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&from_disp)
                                                            .monospace()
                                                            .size(12.0)
                                                            .color(if sel { MUTED } else { with_alpha(MUTED, 140) }),
                                                    )
                                                    .truncate(),
                                                )
                                                .on_hover_text(op.from.display().to_string());
                                            },
                                        );
                                        ui.label(egui::RichText::new("→").size(15.0).color(if sel { ACCENT } else { MUTED }));
                                        // New name
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(col_w, 24.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&to_disp)
                                                            .monospace()
                                                            .size(12.0)
                                                            .color(if has_conflict {
                                                                ERR
                                                            } else if sel {
                                                                OK
                                                            } else {
                                                                with_alpha(MUTED, 160)
                                                            }),
                                                    )
                                                    .truncate(),
                                                )
                                                .on_hover_text(op.to.display().to_string());
                                            },
                                        );
                                    });
                                    // Notes / conflicts line
                                    if has_conflict {
                                        ui.horizontal(|ui| {
                                            pill(ui, "conflict", ERR);
                                            ui.label(
                                                egui::RichText::new(op.conflict.as_deref().unwrap_or("")).size(12.0).color(ERR),
                                            );
                                        });
                                    } else if !op.note.is_empty() || op.kind == OpKind::Companion {
                                        ui.horizontal(|ui| {
                                            if op.kind == OpKind::Companion {
                                                pill(ui, "subtitle", ACCENT);
                                            }
                                            if !op.note.is_empty() {
                                                let color = if op.note.contains("not in the matched") || op.note.contains("No episode title") {
                                                    WARN
                                                } else {
                                                    MUTED
                                                };
                                                ui.label(egui::RichText::new(&op.note).size(11.5).color(color));
                                            }
                                        });
                                    }
                                });
                            ui.add_space(3.0);
                        }
                    }
                });
            for (i, sel) in toggles {
                if let Some(op) = self.plan.ops.get_mut(i) {
                    op.selected = sel;
                }
            }
        }

        if skipped > 0 {
            ui.add_space(8.0);
            card(ui, |ui| {
                ui.label(
                    egui::RichText::new("Skipped — fix these manually on the Library tab")
                        .size(13.0)
                        .strong()
                        .color(WARN),
                );
                ui.add_space(4.0);
                for s in &self.plan.skipped {
                    ui.label(egui::RichText::new(format!("• {s}")).size(12.5).color(MUTED));
                }
            });
        }

        if select_all {
            for op in &mut self.plan.ops {
                if op.conflict.is_none() {
                    op.selected = true;
                }
            }
        }
        if select_none {
            for op in &mut self.plan.ops {
                op.selected = false;
            }
        }
        if apply_clicked {
            self.show_apply_confirm = true;
        }
        if undo_clicked {
            self.undo_last();
        }
    }

    pub fn show_apply_confirm(&mut self, ctx: &egui::Context) {
        if !self.show_apply_confirm {
            return;
        }
        let count = self.plan.selectable_count();
        let mut confirm = false;
        let mut cancel = false;
        let resp = egui::Modal::new(egui::Id::unique("apply_confirm")).show(ctx, |ui| {
            ui.set_width(500.0);
            ui.label(egui::RichText::new("Apply renames?").size(19.0).strong().color(TEXT));
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(format!(
                    "{count} file(s) will be renamed on disk. New folders are created as needed."
                ))
                .size(13.5)
                .color(TEXT),
            );
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(
                    "Existing files are never overwritten — if anything fails, the whole batch is rolled back. You can undo the batch afterwards from the Rename tab or Settings.",
                )
                .size(12.5)
                .color(MUTED),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if primary_button(ui, &format!("Apply {count} rename(s)")).clicked() {
                    confirm = true;
                }
                if ghost_button(ui, "Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if resp.should_close() {
            cancel = true;
        }
        if confirm {
            self.apply_current_plan();
        } else if cancel {
            self.show_apply_confirm = false;
        }
    }
}
