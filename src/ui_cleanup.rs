//! Cleanup tab: choose audio languages to keep, preview which audio tracks will
//! remain, and strip other recognised-language tracks in the background.

use crate::app::{CleanupScope, KuratorApp};
use crate::audio;
use crate::model::{human_size, Id};
use crate::ui_common::*;
use eframe::egui;
use std::collections::HashMap;

impl KuratorApp {
    pub fn ui_cleanup(&mut self, ui: &mut egui::Ui) {
        let mut build_clicked = false;
        let prev_scope = self.cleanup_scope;
        let prev_selected = self.selected;
        let mut open_picker = false;
        let mut settings_changed = false;
        let mut select_all = false;
        let mut select_none = false;
        let mut apply_clicked = false;

        let kept_codes = audio::parse_keep_languages(&self.lib.settings.audio_keep_languages);

        card(ui, |ui| {
            ui.horizontal(|ui| {
                section_label(ui, "Audio cleanup");
                ui.label(
                    egui::RichText::new("· keep the audio languages you want, remove the rest before anything touches your disk")
                        .size(12.5)
                        .color(MUTED),
                );
            });
            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new("Keep audio languages").size(13.0).color(TEXT));
                let btn = if kept_codes.is_empty() {
                    "Choose languages…".to_string()
                } else {
                    format!("Choose languages ({})…", kept_codes.len())
                };
                if primary_button(ui, &btn).clicked() {
                    open_picker = true;
                }
                for code in &kept_codes {
                    let name = audio::language_display_name(code).unwrap_or(code.as_str());
                    pill(ui, &format!("{name} · {code}"), OK);
                }
            });
            if kept_codes.is_empty() {
                ui.label(
                    egui::RichText::new(
                        "No languages selected — choose at least one to keep (e.g. English). Cleanup cannot run without one.",
                    )
                    .size(12.0)
                    .color(WARN),
                );
            }

            ui.add_space(8.0);
            if ui
                .checkbox(
                    &mut self.lib.settings.audio_keep_unknown,
                    "Keep all unknown audio tracks",
                )
                .on_hover_text(
                    "Tracks with a missing, und, unknown or odd/unrecognised language tag are kept untouched when checked; when unchecked they are removed like other non-kept tracks.",
                )
                .changed()
            {
                settings_changed = true;
            }
            muted(
                ui,
                "Tracks in the kept languages (and their codes/shorthands) stay. Tracks in other recognised languages are removed. Unknown/odd tags follow the checkbox above.",
            );

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new("Scope").size(12.5).color(MUTED));
                ui.radio_value(&mut self.cleanup_scope, CleanupScope::Show, "This show only")
                    .on_hover_text("Preview audio cleanup for the show selected in the sidebar");
                ui.radio_value(&mut self.cleanup_scope, CleanupScope::All, "All shows")
                    .on_hover_text("Preview audio cleanup for every non-ignored show in the library");
                ui.add_space(10.0);
                let build_label = if self.cleanup_built {
                    "Rebuild preview"
                } else {
                    "Build preview"
                };
                if primary_button(ui, build_label).clicked() {
                    build_clicked = true;
                }
                if self.cleanup_built && (self.cleanup_dirty || settings_changed) {
                    pill(ui, "Settings or library changed — rebuild preview", WARN);
                }
            });
            if self.cleanup_scope == CleanupScope::Show {
                let selected_name = self
                    .selected
                    .and_then(|id| self.lib.show(id))
                    .map(|s| s.display_name().to_string());
                match selected_name {
                    Some(name) => muted(ui, &format!("Show: {name}")),
                    None => muted(
                        ui,
                        "Show: none selected - pick a show in the sidebar or choose 'All shows'.",
                    ),
                }
            }
            ui.add_space(4.0);
            muted(
                ui,
                "Cleanup is never automatic: a preview is built from the files on disk, and nothing is rewritten until you confirm. Removed tracks cannot be restored by Undo.",
            );
        });
        ui.add_space(10.0);

        if prev_scope != self.cleanup_scope
            || (self.cleanup_scope == CleanupScope::Show && prev_selected != self.selected)
        {
            if self.cleanup_built {
                self.cleanup_dirty = true;
            }
        }
        if settings_changed {
            self.dirty = true;
            if self.cleanup_built {
                self.cleanup_dirty = true;
            }
        }
        if open_picker {
            self.open_language_picker();
        }
        if build_clicked {
            self.build_cleanup_preview();
        }

        if !self.cleanup_built {
            card(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(28.0);
                    ui.label(egui::RichText::new("No cleanup preview yet").size(19.0).strong().color(TEXT));
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(
                            "Choose the languages to keep above, press \"Build preview\" and review which audio tracks will remain and which will be removed.\nRequires ffmpeg and ffprobe in PATH.",
                        )
                        .size(13.5)
                        .color(MUTED),
                    );
                    ui.add_space(28.0);
                });
            });
            return;
        }

        let total = self.cleanup.ops.len();
        let selected = self.cleanup.selectable_count();
        let busy = self.busy > 0;

        if !self.cleanup.warnings.is_empty() {
            card(ui, |ui| {
                ui.label(
                    egui::RichText::new("Cleanup warnings")
                        .size(13.5)
                        .strong()
                        .color(WARN),
                );
                ui.add_space(4.0);
                for w in &self.cleanup.warnings {
                    ui.label(egui::RichText::new(format!("• {w}")).size(12.5).color(WARN));
                }
            });
            ui.add_space(8.0);
        }

        if total == 0 {
            card(ui, |ui| {
                ui.label(
                    egui::RichText::new("No audio tracks would be removed")
                        .size(15.0)
                        .strong()
                        .color(OK),
                );
                ui.add_space(4.0);
                muted(
                    ui,
                    "Every included video is already clean, has only one audio track, has no track in a kept language, or has nothing else to remove.",
                );
            });
        } else {
            card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(format!("{selected} of {total} file(s) selected for audio cleanup"))
                            .size(15.0)
                            .strong()
                            .color(TEXT),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                selected > 0 && !busy,
                                egui::Button::new(
                                    egui::RichText::new(format!("Remove tracks in {selected} file(s)…"))
                                        .color(ERR)
                                        .strong()
                                        .size(14.0),
                                )
                                .fill(with_alpha(ERR, 36))
                                .stroke(egui::Stroke::new(1.0, with_alpha(ERR, 150)))
                                .corner_radius(egui::CornerRadius::same(8)),
                            )
                            .on_hover_text(
                                "Rewrites the selected files in place with ffmpeg. You will be asked to confirm.",
                            )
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
                    });
                });

                let summary = self.cleanup.kept_summary();
                if !summary.is_empty() {
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new("Audio remaining after cleanup:")
                                .size(12.5)
                                .color(MUTED),
                        );
                        for (label, count) in &summary {
                            pill(ui, &format!("{label} · {count} file(s)"), OK);
                        }
                    });
                }
                let (savings_bytes, savings_unknown) = self.cleanup.selected_savings();
                if savings_bytes > 0 || savings_unknown > 0 {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        let text = if savings_bytes > 0 {
                            format!("Estimated space freed: ~{}", human_size(savings_bytes))
                        } else {
                            "Estimated space freed: unavailable".to_string()
                        };
                        ui.label(egui::RichText::new(text).size(13.0).strong().color(OK));
                        if savings_unknown > 0 {
                            ui.label(
                                egui::RichText::new(format!(
                                    "({savings_unknown} selected file(s) could not be estimated)"
                                ))
                                .size(12.0)
                                .color(MUTED),
                            );
                        }
                    });
                }
                ui.add_space(4.0);
                muted(
                    ui,
                    "Demo: green tracks remain after cleanup; red struck-through tracks are removed. At least one kept-language track always remains.",
                );
            });
            ui.add_space(8.0);

            let mut toggles: Vec<(usize, bool)> = Vec::new();
            let mut show_order: Vec<Id> = Vec::new();
            for op in &self.cleanup.ops {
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
                            .cleanup
                            .ops
                            .iter()
                            .find(|o| o.show_id == *show_id)
                            .map(|o| o.show_name.clone())
                            .unwrap_or_default();
                        card(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(
                                egui::RichText::new(&show_name)
                                    .size(15.0)
                                    .strong()
                                    .color(TEXT),
                            );
                        });
                        ui.add_space(4.0);

                        for (i, op) in self
                            .cleanup
                            .ops
                            .iter()
                            .enumerate()
                            .filter(|(_, o)| o.show_id == *show_id)
                        {
                            let disp = op
                                .path
                                .strip_prefix(&root)
                                .unwrap_or(op.path.as_path())
                                .display()
                                .to_string();
                            let mut sel = op.selected;
                            let row_fill = if sel {
                                with_alpha(ACCENT, 16)
                            } else {
                                with_alpha(CARD, 140)
                            };
                            let states = track_states(op);
                            egui::Frame::new()
                                .fill(row_fill)
                                .corner_radius(egui::CornerRadius::same(8))
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        if ui.checkbox(&mut sel, "").changed() {
                                            toggles.push((i, sel));
                                        }
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&disp)
                                                    .monospace()
                                                    .size(12.5)
                                                    .color(if sel { TEXT } else { MUTED }),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(op.path.display().to_string());
                                    });
                                    ui.add_space(3.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            egui::RichText::new("Tracks:")
                                                .size(11.5)
                                                .color(MUTED),
                                        );
                                        for (label, removed) in &states {
                                            track_chip(ui, label, *removed);
                                        }
                                        ui.label(
                                            egui::RichText::new("→ remain:")
                                                .size(11.5)
                                                .color(MUTED),
                                        );
                                        for label in &op.keep_labels {
                                            track_chip(ui, label, false);
                                        }
                                    });
                                    let kept_n = op.keep_labels.len();
                                    let removed_n = op.remove_labels.len();
                                    let savings_note = match op.estimated_savings {
                                        Some(bytes) => format!(" · frees ~{} (est.)", human_size(bytes)),
                                        None => String::new(),
                                    };
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "After cleanup: {kept_n} of {} track(s) remain — remove {removed_n} ({}){savings_note}",
                                            op.track_labels.len(),
                                            op.remove_labels.join(" + ")
                                        ))
                                        .size(11.5)
                                        .color(MUTED),
                                    );
                                });
                            ui.add_space(3.0);
                        }
                    }
                });

            for (i, sel) in toggles {
                if let Some(op) = self.cleanup.ops.get_mut(i) {
                    op.selected = sel;
                }
            }
        }

        if !self.cleanup.ignored.is_empty() {
            ui.add_space(8.0);
            card(ui, |ui| {
                egui::CollapsingHeader::new(format!(
                    "Ignored files ({})",
                    self.cleanup.ignored.len()
                ))
                .default_open(false)
                .show(ui, |ui| {
                    for s in &self.cleanup.ignored {
                        ui.label(egui::RichText::new(format!("• {s}")).size(12.0).color(MUTED));
                    }
                });
            });
        }

        if select_all {
            for op in &mut self.cleanup.ops {
                op.selected = true;
            }
        }
        if select_none {
            for op in &mut self.cleanup.ops {
                op.selected = false;
            }
        }
        if apply_clicked && selected > 0 && !busy {
            self.show_cleanup_confirm = true;
        }
    }

    pub fn open_language_picker(&mut self) {
        self.language_picker_selection = audio::parse_keep_languages(
            &self.lib.settings.audio_keep_languages,
        )
        .into_iter()
        .collect();
        self.language_picker_filter.clear();
        self.language_picker_custom.clear();
        self.language_picker_error = None;
        self.show_language_picker = true;
    }

    pub fn show_language_picker(&mut self, ctx: &egui::Context) {
        if !self.show_language_picker {
            return;
        }
        let mut apply = false;
        let mut cancel = false;
        let mut add_now = false;

        let resp = egui::Modal::new(egui::Id::unique("language_picker")).show(ctx, |ui| {
            ui.set_width(620.0);
            ui.label(
                egui::RichText::new("Audio languages to keep")
                    .size(18.0)
                    .strong()
                    .color(TEXT),
            );
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(
                    "Checked languages are kept; other recognised languages are removed. Tracks tagged differently are kept only when \"Keep all unknown audio tracks\" is enabled.",
                )
                .size(12.5)
                .color(MUTED),
            );
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Search").size(12.5).color(MUTED));
                ui.add(
                    egui::TextEdit::singleline(&mut self.language_picker_filter)
                        .desired_width(240.0)
                        .hint_text("Filter by name or code…"),
                );
                muted(ui, &format!("{} selected", self.language_picker_selection.len()));
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Add language").size(12.5).color(MUTED));
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.language_picker_custom)
                        .desired_width(240.0)
                        .hint_text("ISO code or name, e.g. jpn or Japanese"),
                );
                let enter =
                    edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ghost_button(ui, "Add").clicked() || enter {
                    add_now = true;
                }
            });
            if let Some(err) = &self.language_picker_error {
                ui.label(egui::RichText::new(err).size(12.0).color(WARN));
            }
            if add_now {
                let trimmed = self.language_picker_custom.trim().to_string();
                let codes = audio::parse_keep_languages(&trimmed);
                if codes.is_empty() {
                    self.language_picker_error = Some(format!(
                        "'{trimmed}' is not a recognised language — try an ISO code like jpn or a name like Japanese."
                    ));
                } else {
                    for code in codes {
                        self.language_picker_selection.insert(code);
                    }
                    self.language_picker_custom.clear();
                    self.language_picker_error = None;
                }
            }
            ui.add_space(6.0);

            let filter = self.language_picker_filter.trim().to_lowercase();
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for &code in audio::all_language_codes() {
                        let name = audio::language_display_name(code).unwrap_or(code);
                        if !filter.is_empty() {
                            let hay = format!("{name} {code}").to_lowercase();
                            if !hay.contains(&filter) {
                                continue;
                            }
                        }
                        let mut checked = self.language_picker_selection.contains(code);
                        if ui
                            .checkbox(&mut checked, format!("{name} ({code})"))
                            .changed()
                        {
                            if checked {
                                self.language_picker_selection.insert(code.to_string());
                            } else {
                                self.language_picker_selection.remove(code);
                            }
                        }
                    }
                });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if primary_button(ui, "Apply languages").clicked() {
                    apply = true;
                }
                if ghost_button(ui, "Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if resp.should_close() {
            cancel = true;
        }

        if apply {
            let codes: Vec<String> = audio::all_language_codes()
                .iter()
                .filter(|c| self.language_picker_selection.contains(**c))
                .map(|c| c.to_string())
                .collect();
            if codes.is_empty() {
                self.language_picker_error =
                    Some("Choose at least one language to keep.".to_string());
            } else {
                self.lib.settings.audio_keep_languages = codes.join(", ");
                self.dirty = true;
                if self.cleanup_built {
                    self.cleanup_dirty = true;
                }
                self.show_language_picker = false;
                self.language_picker_error = None;
                let names: Vec<String> = codes
                    .iter()
                    .map(|c| {
                        let n = audio::language_display_name(c).unwrap_or(c.as_str());
                        format!("{n} ({c})")
                    })
                    .collect();
                self.set_info(format!("Audio languages to keep: {}.", names.join(", ")));
            }
        } else if cancel {
            self.show_language_picker = false;
        }
    }

    pub fn show_cleanup_confirm(&mut self, ctx: &egui::Context) {
        if !self.show_cleanup_confirm {
            return;
        }
        let count = self.cleanup.selectable_count();
        let kept_codes = audio::parse_keep_languages(&self.lib.settings.audio_keep_languages);
        let keep_unknown = self.lib.settings.audio_keep_unknown;
        let kept_names: Vec<String> = kept_codes
            .iter()
            .map(|c| {
                let n = audio::language_display_name(c).unwrap_or(c.as_str());
                format!("{n} ({c})")
            })
            .collect();

        let mut confirm = false;
        let mut cancel = false;
        let resp = egui::Modal::new(egui::Id::unique("cleanup_confirm")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.label(
                egui::RichText::new("Remove audio tracks?")
                    .size(19.0)
                    .strong()
                    .color(TEXT),
            );
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(format!(
                    "{count} file(s) will be rewritten in place with ffmpeg. Tracks not in the kept languages will be permanently removed."
                ))
                .size(13.5)
                .color(TEXT),
            );
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(format!("Kept languages: {}", kept_names.join(", ")))
                    .size(12.5)
                    .color(OK),
            );
            ui.label(
                egui::RichText::new(if keep_unknown {
                    "Unknown/untagged tracks: kept"
                } else {
                    "Unknown/untagged tracks: removed"
                })
                .size(12.5)
                .color(MUTED),
            );
            {
                let (savings_bytes, savings_unknown) = self.cleanup.selected_savings();
                if savings_bytes > 0 || savings_unknown > 0 {
                    ui.add_space(4.0);
                    let mut text = if savings_bytes > 0 {
                        format!("Estimated space freed: ~{}", human_size(savings_bytes))
                    } else {
                        "Estimated space freed: unavailable".to_string()
                    };
                    if savings_unknown > 0 {
                        text.push_str(&format!(
                            " ({savings_unknown} file(s) could not be estimated)"
                        ));
                    }
                    ui.label(egui::RichText::new(text).size(12.5).color(OK));
                }
            }
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(
                    "Audio removal cannot be undone from Kurator's history. Each file is remuxed (stream copy, no re-encode) into a hidden temporary file next to the original, which replaces it only if ffmpeg succeeds. Never removes every audio track.",
                )
                .size(12.5)
                .color(WARN),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(format!("Remove tracks from {count} file(s)"))
                                .color(ERR)
                                .strong()
                                .size(14.0),
                        )
                        .fill(with_alpha(ERR, 36))
                        .stroke(egui::Stroke::new(1.0, with_alpha(ERR, 170)))
                        .corner_radius(egui::CornerRadius::same(8)),
                    )
                    .clicked()
                {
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
            self.apply_cleanup(ctx);
        } else if cancel {
            self.show_cleanup_confirm = false;
        }
    }
}

fn track_states(op: &audio::AudioOp) -> Vec<(String, bool)> {
    let mut remove_counts: HashMap<&str, usize> = HashMap::new();
    for label in &op.remove_labels {
        *remove_counts.entry(label.as_str()).or_default() += 1;
    }
    op.track_labels
        .iter()
        .map(|label| {
            let c = remove_counts.entry(label.as_str()).or_insert(0);
            if *c > 0 {
                *c -= 1;
                (label.clone(), true)
            } else {
                (label.clone(), false)
            }
        })
        .collect()
}

fn track_chip(ui: &mut egui::Ui, text: &str, removed: bool) {
    let (fg, bg) = if removed {
        (ERR, with_alpha(ERR, 24))
    } else {
        (OK, with_alpha(OK, 26))
    };
    let mut rt = egui::RichText::new(text).size(11.5).color(fg).strong();
    if removed {
        rt = rt.strikethrough();
    }
    egui::Frame::new()
        .fill(bg)
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(rt);
        });
}
