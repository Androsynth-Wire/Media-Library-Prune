//! Settings tab: library folders, rename templates, API keys, undo history and reset.

use crate::app::{BrowserTarget, KuratorApp};
use crate::model::*;
use crate::rename;
use crate::ui_common::*;
use eframe::egui;
use std::path::PathBuf;

impl KuratorApp {
    fn example_lines(&self) -> Vec<String> {
        let s = &self.lib.settings;
        vec![
            rename::example_path(s, MediaKind::Tv, "Cowboy Bebop", 1998, 1, 2, "Stray Dog Strut", Some(76885), Some(30991)),
            rename::example_path(s, MediaKind::Anime, "Frieren", 2023, 1, 3, "Killing Magic", None, None),
            rename::example_path(s, MediaKind::Movie, "Spirited Away", 2001, 0, 0, "", None, Some(129)),
        ]
    }

    pub fn ui_settings(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut changed = false;
        let mut add_root = false;
        let mut remove_root: Option<usize> = None;
        let mut rescan = false;
        let mut reset_templates = false;
        let mut undo_clicked = false;
        let mut forget_clicked = false;

        let examples = self.example_lines();
        let roots_info: Vec<(PathBuf, MediaKind)> = self
            .lib
            .roots
            .iter()
            .map(|r| (r.clone(), self.lib.root_kind(r)))
            .collect();
        let mut root_kind_change: Option<(PathBuf, MediaKind)> = None;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt("settings_scroll")
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(1150.0));
                ui.label(egui::RichText::new("Settings").size(24.0).strong().color(TEXT));
                ui.add_space(10.0);

                // ---- Library folders -------------------------------------------
                card(ui, |ui| {
                    section_label(ui, "Library folders");
                    ui.add_space(6.0);
                    let roots = roots_info.clone();
                    if roots.is_empty() {
                        muted(ui, "No library folders yet.");
                    }
                    for (i, (root, kind)) in roots.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(root.display().to_string())
                                        .monospace()
                                        .size(12.5)
                                        .color(TEXT),
                                )
                                .truncate(),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if danger_button(ui, "Remove")
                                    .on_hover_text("Forget this folder in Kurator. Your files are not touched.")
                                    .clicked()
                                {
                                    remove_root = Some(i);
                                }
                                let mut selected_kind = *kind;
                                egui::ComboBox::from_id_salt(("root_kind_combo", i))
                                    .selected_text(
                                        egui::RichText::new(root_kind_label(selected_kind)).size(12.5),
                                    )
                                    .width(140.0)
                                    .show_ui(ui, |ui| {
                                        for k in [
                                            MediaKind::Unknown,
                                            MediaKind::Tv,
                                            MediaKind::Anime,
                                            MediaKind::Movie,
                                        ] {
                                            if ui
                                                .selectable_value(
                                                    &mut selected_kind,
                                                    k,
                                                    root_kind_label(k),
                                                )
                                                .changed()
                                            {
                                                root_kind_change = Some((root.clone(), k));
                                            }
                                        }
                                    });
                                ui.label(egui::RichText::new("Folder default").size(12.0).color(MUTED));
                            });
                        });
                    }
                    ui.add_space(2.0);
                    muted(
                        ui,
                        "Folder default sets TV show / Anime / Movie for everything inside that folder. Override it per show on the Library tab (\"Treat as\").",
                    );
                    ui.add_space(4.0);
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if primary_button(ui, "+ Add folder").clicked() {
                            add_root = true;
                        }
                        if ghost_button(ui, "Rescan now").clicked() {
                            rescan = true;
                        }
                        ui.add_space(8.0);
                        if ui
                            .checkbox(&mut self.lib.settings.recursive, "Scan subfolders")
                            .changed()
                        {
                            changed = true;
                        }
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new("Ignore files smaller than").size(12.5).color(MUTED));
                        if ui
                            .add(
                                egui::DragValue::new(&mut self.lib.settings.min_video_mb)
                                    .range(0..=100_000)
                                    .suffix(" MB"),
                            )
                            .changed()
                        {
                            changed = true;
                        }
                    });
                });
                ui.add_space(10.0);

                // ---- Templates --------------------------------------------------
                card(ui, |ui| {
                    section_label(ui, "Rename templates");
                    ui.add_space(2.0);
                    ui.label(
                        egui::RichText::new(rename::template_help())
                            .size(12.0)
                            .color(MUTED),
                    );
                    ui.add_space(8.0);
                    egui::Grid::new("templates_grid")
                        .num_columns(2)
                        .spacing([16.0, 8.0])
                        .show(ui, |ui| {
                            let s = &mut self.lib.settings;
                            let mut row = |ui: &mut egui::Ui, label: &str, field: &mut String, hint: &str| {
                                ui.label(egui::RichText::new(label).size(13.0).color(TEXT));
                                let r = ui.add(
                                    egui::TextEdit::singleline(field)
                                        .desired_width(600.0)
                                        .font(egui::TextStyle::Monospace)
                                        .hint_text(hint.to_string()),
                                );
                                if r.changed() {
                                    changed = true;
                                }
                                ui.end_row();
                            };
                            row(ui, "Show folder", &mut s.show_folder_template, "{show} ({year})");
                            row(ui, "Movie folder", &mut s.movie_folder_template, "{show} ({year})");
                            row(ui, "Season folder", &mut s.season_folder_template, "Season {season:02}");
                            row(ui, "TV episode file", &mut s.tv_file_template, "{show} - S{season:02}E{episode:02} - {title}");
                            row(ui, "Anime episode file", &mut s.anime_file_template, "{show} - S{season:02}E{episode:02} - {title}");
                            row(ui, "Movie file", &mut s.movie_file_template, "{show} ({year})");
                        });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .checkbox(&mut self.lib.settings.append_tvdb_id, "Append [tvdbid-NNN] to show folders")
                            .changed()
                        {
                            changed = true;
                        }
                        if ui
                            .checkbox(&mut self.lib.settings.append_tmdb_id, "Append [tmdbid-NNN] to movie folders")
                            .changed()
                        {
                            changed = true;
                        }
                        if ui
                            .checkbox(&mut self.lib.settings.include_companions, "Rename subtitle files with their video")
                            .changed()
                        {
                            changed = true;
                        }
                    });
                    ui.add_space(8.0);
                    egui::Frame::new()
                        .fill(egui::Color32::from_rgb(0x15, 0x18, 0x20))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new("Example with the current templates").size(11.0).color(MUTED).strong());
                            ui.add_space(2.0);
                            for line in &examples {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(line).monospace().size(12.0).color(OK)).wrap(),
                                );
                            }
                        });
                    ui.add_space(6.0);
                    if ghost_button(ui, "Reset templates to defaults").clicked() {
                        reset_templates = true;
                    }
                });
                ui.add_space(10.0);

                // Audio-track cleanup lives on its own Cleanup tab, so there is nothing
                // to configure here.

                // ---- Providers ---------------------------------------------------
                card(ui, |ui| {
                    section_label(ui, "Metadata providers");
                    ui.add_space(2.0);
                    ui.label(
                        egui::RichText::new(
                            "TVmaze, AniList and MyAnimeList ratings (via Jikan) work without a key. TheTVDB (TV shows) and TMDB (movies & TV) need a free API key from your account on their websites.",
                        )
                        .size(12.5)
                        .color(MUTED),
                    );
                    ui.add_space(8.0);
                    egui::Grid::new("favorite_source_grid")
                        .num_columns(2)
                        .spacing([16.0, 8.0])
                        .show(ui, |ui| {
                            let s = &mut self.lib.settings;
                            let tvdb_needs_key = s.tvdb_api_key.trim().is_empty();
                            let tmdb_needs_key = s.tmdb_api_key.trim().is_empty();
                            let mut source_row = |ui: &mut egui::Ui, label: &str, field: &mut Provider| {
                                ui.label(egui::RichText::new(label).size(13.0).color(TEXT));
                                egui::ComboBox::from_id_salt(("favorite_source", label))
                                    .selected_text(egui::RichText::new(field.label()).size(12.5))
                                    .width(180.0)
                                    .show_ui(ui, |ui| {
                                        for p in [
                                            Provider::Tvmaze,
                                            Provider::AniList,
                                            Provider::Tvdb,
                                            Provider::Tmdb,
                                        ] {
                                            let needs_key = match p {
                                                Provider::Tvdb => tvdb_needs_key,
                                                Provider::Tmdb => tmdb_needs_key,
                                                _ => false,
                                            };
                                            let text = if needs_key {
                                                format!("{} (API key needed)", p.label())
                                            } else {
                                                p.label().to_string()
                                            };
                                            if ui.selectable_value(field, p, text).changed() {
                                                changed = true;
                                            }
                                        }
                                    });
                                ui.end_row();
                            };
                            source_row(ui, "Favourite source for TV shows", &mut s.favorite_tv_source);
                            source_row(ui, "Favourite source for anime", &mut s.favorite_anime_source);
                            source_row(ui, "Favourite source for movies", &mut s.favorite_movie_source);
                        });
                    ui.add_space(4.0);
                    muted(
                        ui,
                        "The metadata match Source dropdown starts on the favourite source for the show's kind. You can still pick a different source for any show.",
                    );
                    ui.add_space(8.0);
                    egui::Grid::new("api_grid")
                        .num_columns(3)
                        .spacing([16.0, 8.0])
                        .show(ui, |ui| {
                            let s = &mut self.lib.settings;
                            ui.label(egui::RichText::new("TheTVDB API key").size(13.0).color(TEXT));
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut s.tvdb_api_key)
                                        .password(true)
                                        .desired_width(380.0)
                                        .hint_text("v4 API key"),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            muted(ui, "thetvdb.com → Account → API Keys");
                            ui.end_row();

                            ui.label(egui::RichText::new("TheTVDB PIN (optional)").size(13.0).color(TEXT));
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut s.tvdb_pin)
                                        .password(true)
                                        .desired_width(380.0),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            muted(ui, "Only needed for subscriber keys");
                            ui.end_row();

                            ui.label(egui::RichText::new("TMDB API key").size(13.0).color(TEXT));
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut s.tmdb_api_key)
                                        .password(true)
                                        .desired_width(380.0)
                                        .hint_text("v3 API key"),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            muted(ui, "themoviedb.org → Settings → API");
                            ui.end_row();

                            ui.label(egui::RichText::new("MyAnimeList Client ID (optional)").size(13.0).color(TEXT));
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut s.mal_client_id)
                                        .password(true)
                                        .desired_width(380.0)
                                        .hint_text("X-MAL-CLIENT-ID"),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            muted(ui, "myanimelist.net → Preferences → API (used if Jikan is unavailable)");
                            ui.end_row();
                        });
                    ui.add_space(4.0);
                    muted(
                        ui,
                        "Keys are stored only in your local Kurator config file (~/.config/kurator/library.json).",
                    );
                });
                ui.add_space(10.0);

                // ---- Undo history ------------------------------------------------
                card(ui, |ui| {
                    section_label(ui, "Rename history & undo");
                    ui.add_space(4.0);
                    let undo_list: Vec<(String, String, usize)> = self
                        .lib
                        .undo
                        .iter()
                        .rev()
                        .map(|b| (b.time.clone(), b.label.clone(), b.ops.len()))
                        .collect();
                    if undo_list.is_empty() {
                        muted(ui, "No renames have been applied yet.");
                    } else {
                        ui.horizontal(|ui| {
                            if primary_button(ui, &format!("Undo last batch ({} file(s))", undo_list[0].2)).clicked() {
                                undo_clicked = true;
                            }
                            muted(ui, "Undo restores the previous file and folder names.");
                        });
                        ui.add_space(6.0);
                        for (i, (time, label, _)) in undo_list.iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(format!("{time}  ·  {label}"))
                                        .size(12.5)
                                        .color(if i == 0 { TEXT } else { MUTED }),
                                );
                                if i == 0 {
                                    pill(ui, "latest", ACCENT);
                                }
                            });
                        }
                    }
                });
                ui.add_space(10.0);

                // ---- Danger zone --------------------------------------------------
                card(ui, |ui| {
                    section_label(ui, "Danger zone");
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        if danger_button(ui, "Forget library").clicked() {
                            forget_clicked = true;
                        }
                        muted(
                            ui,
                            "Clears shows, matches, library folders and undo history inside Kurator. Files on disk are never deleted.",
                        );
                    });
                });
                ui.add_space(20.0);
            });

        if let Some((root, kind)) = root_kind_change {
            self.lib.set_root_kind(&root, kind);
            let ids: Vec<Id> = self
                .lib
                .shows
                .iter()
                .filter(|s| s.root == root && s.kind_override.is_none())
                .map(|s| s.id)
                .collect();
            for id in ids {
                if let Some(show) = self.lib.show_mut(id) {
                    show.kind = if kind != MediaKind::Unknown {
                        kind
                    } else {
                        show.auto_kind()
                    };
                }
            }
            self.dirty = true;
            self.plan_dirty = true;
            self.cleanup_dirty = true;
            self.set_info(format!(
                "Folder default for {} set to {}.",
                root.display(),
                root_kind_label(kind)
            ));
        }
        if changed {
            self.dirty = true;
            self.plan_dirty = true;
            self.cleanup_dirty = true;
        }
        if reset_templates {
            let d = Settings::default();
            let s = &mut self.lib.settings;
            s.tv_file_template = d.tv_file_template;
            s.anime_file_template = d.anime_file_template;
            s.movie_file_template = d.movie_file_template;
            s.show_folder_template = d.show_folder_template;
            s.season_folder_template = d.season_folder_template;
            s.movie_folder_template = d.movie_folder_template;
            s.append_tvdb_id = d.append_tvdb_id;
            s.append_tmdb_id = d.append_tmdb_id;
            s.include_companions = d.include_companions;
            self.dirty = true;
            self.plan_dirty = true;
            self.cleanup_dirty = true;
            self.set_info("Templates reset to defaults.");
        }
        if add_root {
            self.open_browser(BrowserTarget::AddRoot);
        }
        if let Some(i) = remove_root {
            if i < self.lib.roots.len() {
                let removed = self.lib.roots.remove(i);
                self.lib.root_kinds.remove(&Library::root_key(&removed));
                // Removing a library folder also forgets the shows that belonged to it
                // (including offline ones), since the user explicitly removed the root.
                self.lib.shows.retain(|s| s.root != removed);
                if self.selected.is_some_and(|id| self.lib.show(id).is_none()) {
                    self.selected = None;
                    self.search = Default::default();
                }
                self.plan = Default::default();
                self.plan_built = false;
                self.dirty = true;
                self.plan_dirty = true;
                self.cleanup = crate::audio::CleanupPlan::default();
                self.cleanup_built = false;
                self.cleanup_dirty = true;
                if self.lib.roots.is_empty() {
                    self.lib.shows.clear();
                    self.selected = None;
                    self.search = Default::default();
                    self.set_info("Library folder removed. Your files were not touched.");
                } else {
                    self.start_scan(&ctx);
                }
            }
        }
        if rescan {
            self.start_scan(&ctx);
        }
        if undo_clicked {
            self.undo_last();
        }
        if forget_clicked {
            self.show_forget_confirm = true;
        }
    }

    pub fn show_forget_confirm(&mut self, ctx: &egui::Context) {
        if !self.show_forget_confirm {
            return;
        }
        let mut confirm = false;
        let mut cancel = false;
        let resp = egui::Modal::new(egui::Id::unique("forget_confirm")).show(ctx, |ui| {
            ui.set_width(450.0);
            ui.label(egui::RichText::new("Forget library?").size(19.0).strong().color(TEXT));
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(
                    "Kurator will forget its shows, matches, library folders and undo history. Your files on disk are NOT deleted or changed.",
                )
                .size(13.5)
                .color(TEXT),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if danger_button(ui, "Forget library").clicked() {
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
            self.lib.shows.clear();
            self.lib.roots.clear();
            self.lib.root_kinds.clear();
            self.lib.undo.clear();
            self.selected = None;
            self.search = Default::default();
            self.plan = Default::default();
            self.plan_built = false;
            self.plan_dirty = false;
            self.show_forget_confirm = false;
            self.dirty = true;
            self.tab = crate::app::Tab::Library;
            self.set_info("Library forgotten. Your files were not touched.");
        } else if cancel {
            self.show_forget_confirm = false;
        }
    }
}

fn root_kind_label(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Unknown => "Auto-detect",
        _ => kind_label(kind),
    }
}
