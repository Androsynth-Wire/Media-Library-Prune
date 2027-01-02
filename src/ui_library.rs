//! Library tab: selected show details, metadata matching and the episode table.

use crate::app::{
    auto_map_absolute, default_provider_for, open_in_file_manager, open_url, renumber_sequential,
    reset_numbering, BrowserTarget, KuratorApp,
};
use crate::audio;
use crate::metadata::SearchResult;
use crate::model::*;
use crate::ui_common::*;
use eframe::egui;
use std::collections::HashMap;

/// Distinct audio languages across a show's files, with the number of files each
/// language appears in (e.g. English · 12, French · 1), most common first.
fn show_audio_languages(show: &ShowItem) -> Vec<(String, String, usize)> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for f in &show.files {
        let Some(info) = f.media_info.as_ref() else {
            continue;
        };
        for code in &info.audio_languages {
            *counts.entry(code.clone()).or_default() += 1;
        }
    }
    let mut out: Vec<(String, String, usize)> = counts
        .into_iter()
        .map(|(code, count)| {
            let name = audio::language_display_name(&code)
                .unwrap_or(code.as_str())
                .to_string();
            (name, code, count)
        })
        .collect();
    out.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    out
}

impl KuratorApp {
    pub fn ui_library(&mut self, ui: &mut egui::Ui) {
        if self.lib.roots.is_empty() && self.lib.shows.is_empty() {
            self.welcome(ui);
            return;
        }
        let Some(show_id) = self.selected else {
            ui.vertical_centered(|ui| {
                ui.add_space(80.0);
                ui.label(egui::RichText::new("Select a show on the left").size(20.0).color(MUTED));
                muted(ui, "or press \"+ Add folder\" to add another library folder.");
            });
            return;
        };
        let Some(mut show) = self.lib.show(show_id).cloned() else {
            self.selected = None;
            return;
        };
        // Fill any uncached codec / language / size info in the background; cached
        // shows do no work here, so selecting a show never stalls the UI.
        self.ensure_media_info(ui.ctx(), Some(show_id));

        let mut changed = false;
        let mut write_back = false;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(1250.0));
                self.show_header(ui, &mut show, &mut write_back);
                ui.add_space(10.0);
                self.match_card(ui, &mut show, &mut write_back);
                ui.add_space(10.0);
                let kind = show.kind_or_guess();
                if kind == MediaKind::Movie {
                    self.movie_card(ui, &mut show, &mut changed);
                } else {
                    self.episodes_card(ui, &mut show, &mut changed);
                }
                ui.add_space(24.0);
            });

        if changed || write_back {
            if let Some(target) = self.lib.show_mut(show_id) {
                *target = show;
            }
            self.dirty = true;
            self.plan_dirty = true;
            self.cleanup_dirty = true;
        }
    }

    fn welcome(&mut self, ui: &mut egui::Ui) {
        let mut add_clicked = false;
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.add_space(46.0);
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new("KURATOR").size(15.0).strong().color(ACCENT));
                ui.add_space(4.0);
                ui.label(egui::RichText::new("Your anime, TV and movie collection — finally tidy.").size(28.0).strong().color(TEXT));
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("A native collection manager for Kodi-ready file names. No downloading, no automatic changes.")
                        .size(14.5)
                        .color(MUTED),
                );
                ui.add_space(26.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(640.0, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        card(ui, |ui| {
                            ui.set_min_width(600.0);
                            let steps = [
                                ("1", "Add your library folder", "The folder that contains your show folders (or loose episode files). Kurator scans it and groups files into shows."),
                                ("2", "Match shows to metadata", "Pick the right show from TVmaze, AniList, TheTVDB or TMDB. Kurator lists the episodes you have and the ones you are missing."),
                                ("3", "Fix anything by hand", "Edit season / episode numbers, override titles, or mark a folder as a movie."),
                                ("4", "Preview, then rename", "Build a preview of every old → new name, review it, and press Apply. Every batch can be undone."),
                            ];
                            for (n, title, text) in steps {
                                ui.horizontal(|ui| {
                                    badge(ui, n, DARK_TEXT, ACCENT);
                                    ui.vertical(|ui| {
                                        ui.label(egui::RichText::new(title).strong().size(15.0).color(TEXT));
                                        ui.label(egui::RichText::new(text).size(13.0).color(MUTED));
                                    });
                                });
                                ui.add_space(10.0);
                            }
                        });
                    },
                );
                ui.add_space(22.0);
                if primary_button(ui, "  +  Add library folder  ").clicked() {
                    add_clicked = true;
                }
                ui.add_space(10.0);
                ui.label(
                    egui::RichText::new("Nothing is renamed until you review a preview and click Apply.")
                        .size(12.5)
                        .color(MUTED),
                );
            });
        });
        if add_clicked {
            self.open_browser(BrowserTarget::AddRoot);
        }
    }

    fn show_header(&mut self, ui: &mut egui::Ui, show: &mut ShowItem, write_back: &mut bool) {
        let ctx = ui.ctx().clone();
        let poster_url = show.matched.as_ref().and_then(|m| m.poster_url.clone());
        if let Some(url) = &poster_url {
            self.request_poster(&ctx, url);
        }
        let root_kind = self.lib.root_kind(&show.root);
        let has_folder_default = root_kind != MediaKind::Unknown;
        let folder_default = if has_folder_default {
            root_kind
        } else {
            show.auto_kind()
        };
        let disk_size = show
            .disk_size
            .as_ref()
            .filter(|d| d.is_fresh(show))
            .map(|d| d.bytes)
            .unwrap_or_else(|| show.total_size());
        let scanning = self.is_media_scanning(show.id);
        let languages = show_audio_languages(show);
        let mut rename_clicked = false;
        let mut cleanup_clicked = false;
        let mut rescan_clicked = false;
        let mut remove_clicked = false;
        card(ui, |ui| {
            ui.horizontal(|ui| {
                let _ = self.poster(ui, poster_url.as_deref(), show.display_name(), 156.0, 234.0);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(show.display_name()).size(24.0).strong().color(TEXT));
                        if let Some(y) = show.year() {
                            ui.label(egui::RichText::new(format!("({y})")).size(16.0).color(MUTED));
                        }
                    });
                    ui.add_space(2.0);
                    ui.horizontal_wrapped(|ui| {
                        let kind = show.kind_or_guess();
                        pill(ui, kind_label(kind), kind_color(kind));
                        if let Some(m) = &show.matched {
                            pill(ui, &format!("{} #{}", m.provider.label(), m.remote_id), OK);
                        } else {
                            pill(ui, "Not matched", WARN);
                        }
                        if show.ignored {
                            pill(ui, "Ignored", MUTED);
                        }
                        if show.missing {
                            pill(ui, "Missing / offline", MUTED);
                        }
                        pill(ui, &format!("{} on disk", human_size(disk_size)), ACCENT)
                            .on_hover_text(format!(
                                "Total size of everything in the show folder on disk ({}).{}",
                                show.dir.display(),
                                if show.missing {
                                    " Folder offline — showing last known video size."
                                } else if scanning {
                                    " Measuring folder size in the background…"
                                } else {
                                    ""
                                }
                            ));
                    });
                    if show.missing {
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(
                                "Folder not found on disk. The metadata match and edits are kept; reconnect the drive and rescan, or delete the show from the library.",
                            )
                            .size(12.5)
                            .color(MUTED),
                        );
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(show.dir.display().to_string())
                                    .monospace()
                                    .size(12.0)
                                    .color(MUTED),
                            )
                            .truncate(),
                        );
                    });
                    ui.add_space(6.0);
                    if show.kind_or_guess() != MediaKind::Movie {
                        if let Some((owned, total)) = show.episode_progress() {
                            if total > 0 {
                                let bar_color = if owned >= total { OK } else { ACCENT };
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(format!("{owned}/{total} episodes owned"))
                                            .size(12.0)
                                            .color(if owned >= total { OK } else { MUTED })
                                            .strong(),
                                    );
                                    let missing_n = total.saturating_sub(owned);
                                    if missing_n > 0 {
                                        ui.label(
                                            egui::RichText::new(format!("({missing_n} missing)"))
                                                .size(12.0)
                                                .color(WARN),
                                        );
                                    }
                                });
                                ui.allocate_ui(egui::vec2(260.0, 6.0), |ui| {
                                    progress_bar(ui, owned as f32 / total as f32, 6.0, bar_color);
                                });
                                ui.add_space(4.0);
                            }
                        }
                    }
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new("Audio languages").size(12.5).color(MUTED));
                        if languages.is_empty() {
                            if scanning {
                                ui.spinner();
                                ui.label(egui::RichText::new("Inspecting files in the background…").size(12.0).color(MUTED));
                            } else {
                                ui.label(egui::RichText::new("—").size(12.0).color(MUTED))
                                    .on_hover_text("No audio languages detected (requires ffprobe)");
                            }
                        } else {
                            for (name, code, count) in &languages {
                                pill(ui, &format!("{name} · {count}"), OK).on_hover_text(format!(
                                    "{name} ({code}) — present in {count} of {} file(s)",
                                    show.files.len()
                                ));
                            }
                            if scanning {
                                ui.spinner();
                            }
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        let cleanup_resp = ghost_button(ui, "Cleanup audio tracks…")
                            .on_hover_text(
                                "Opens the audio cleanup preview for this show only. Nothing is rewritten until you confirm (requires ffmpeg).",
                            );
                        if cleanup_resp.clicked() {
                            cleanup_clicked = true;
                        }
                        if ghost_button(ui, "Rescan show")
                            .on_hover_text(
                                "Recheck this show's files on disk and refresh the cached video codec, audio languages and folder size (useful if files were swapped while keeping their names).",
                            )
                            .clicked()
                        {
                            rescan_clicked = true;
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        let rename_resp = primary_button_enabled(ui, !show.missing, "Rename this show…")
                            .on_hover_text(
                                "Opens the rename preview for this show only. Nothing is renamed until you review the preview and press Apply.",
                            );
                        if rename_resp.clicked() {
                            rename_clicked = true;
                        }
                        let open_resp = ui.add_enabled(
                            !show.missing,
                            egui::Button::new(
                                egui::RichText::new("Open folder")
                                    .size(13.0)
                                    .color(if show.missing { with_alpha(MUTED, 130) } else { TEXT }),
                            )
                            .fill(egui::Color32::TRANSPARENT)
                            .stroke(egui::Stroke::new(1.0, BORDER))
                            .corner_radius(egui::CornerRadius::same(8)),
                        );
                        if open_resp.clicked() {
                            open_in_file_manager(&show.dir);
                        }
                        if danger_button(ui, "Delete from library")
                            .on_hover_text(
                                "Forgets this show and its metadata match inside Kurator. Files on disk are not deleted.",
                            )
                            .clicked()
                        {
                            remove_clicked = true;
                        }
                    });
                    if !show.notes.is_empty() {
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new(&show.notes).size(12.5).color(WARN));
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    let mut ignored = show.ignored;
                    if ui
                        .checkbox(&mut ignored, egui::RichText::new("Ignore folder").size(12.5).color(MUTED))
                        .on_hover_text("Ignored folders are skipped in previews and reports")
                        .changed()
                    {
                        show.ignored = ignored;
                        *write_back = true;
                    }
                    let selected_text = if show.kind_override.is_some() {
                        format!("{} (override)", kind_label(show.kind))
                    } else if has_folder_default {
                        format!("{} (folder default)", kind_label(show.kind))
                    } else {
                        format!("{} (auto)", kind_label(show.kind))
                    };
                    let mut new_override: Option<Option<MediaKind>> = None;
                    egui::ComboBox::from_id_salt(("kind_combo", show.id))
                        .selected_text(egui::RichText::new(selected_text).size(12.5))
                        .width(195.0)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(
                                    show.kind_override.is_none(),
                                    format!(
                                        "Folder default ({})",
                                        if has_folder_default { kind_label(folder_default) } else { "Auto-detect" }
                                    ),
                                )
                                .clicked()
                            {
                                new_override = Some(None);
                            }
                            for k in [MediaKind::Tv, MediaKind::Anime, MediaKind::Movie] {
                                if ui
                                    .selectable_label(
                                        show.kind_override == Some(k),
                                        format!("Override: {}", kind_label(k)),
                                    )
                                    .clicked()
                                {
                                    new_override = Some(Some(k));
                                }
                            }
                        });
                    if let Some(choice) = new_override {
                        show.kind_override = choice;
                        show.kind = choice.unwrap_or(folder_default);
                        *write_back = true;
                    }
                    ui.label(egui::RichText::new("Treat as").size(12.0).color(MUTED));
                });
            });
        });
        if rename_clicked {
            self.preview_show_rename(show.id);
        }
        if cleanup_clicked {
            self.preview_show_cleanup(show.id);
        }
        if rescan_clicked {
            self.rescan_show_media(&ctx, show.id);
        }
        if remove_clicked {
            self.show_remove_confirm = Some(show.id);
        }
    }

    fn match_card(&mut self, ui: &mut egui::Ui, show: &mut ShowItem, write_back: &mut bool) {
        let show_id = show.id;
        let ctx = ui.ctx().clone();
        card(ui, |ui| {
            ui.horizontal(|ui| {
                section_label(ui, "Metadata match");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.matching.contains(&show_id) {
                        ui.spinner();
                        ui.label(egui::RichText::new("Fetching episode list…").size(12.5).color(MUTED));
                    }
                });
            });
            ui.add_space(4.0);

            if let Some(m) = show.matched.clone() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("●").size(12.0).color(OK));
                    ui.label(
                        egui::RichText::new(format!(
                            "Matched to {} ({})",
                            m.name,
                            m.year.map(|y| y.to_string()).unwrap_or_else(|| "year unknown".into())
                        ))
                        .strong()
                        .size(15.0)
                        .color(TEXT),
                    );
                    ui.label(
                        egui::RichText::new(format!(
                            "· {} · {} episode(s) in metadata",
                            m.provider.label(),
                            m.episodes.len()
                        ))
                        .size(13.0)
                        .color(MUTED),
                    );
                });
                if !m.overview.is_empty() {
                    ui.add_space(4.0);
                    ui.add(egui::Label::new(egui::RichText::new(&m.overview).size(13.0).color(MUTED)).wrap());
                }
                // Extra metadata: rating, status, runtime, genres, studios, links.
                let has_details = m.rating.is_some()
                    || !m.genres.is_empty()
                    || !m.studios.is_empty()
                    || m.status.is_some()
                    || m.runtime.is_some()
                    || m.season_label.is_some()
                    || m.source.is_some()
                    || m.mal_url.is_some()
                    || m.page_url.is_some();
                if has_details {
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if let (Some(rating), Some(source)) = (m.rating, m.rating_source.as_deref()) {
                            let label = match m.rating_votes {
                                Some(v) if v > 0 => {
                                    format!("★ {:.1} {} · {}", rating, source, format_votes(v))
                                }
                                _ => format!("★ {:.1} {}", rating, source),
                            };
                            pill(ui, &label, WARN);
                        }
                        if let Some(status) = &m.status {
                            pill(ui, status, OK);
                        }
                        if let Some(runtime) = m.runtime {
                            pill(ui, &format!("{runtime} min"), ACCENT);
                        }
                        if let Some(season) = &m.season_label {
                            pill(ui, season, ACCENT);
                        }
                        if let Some(source) = &m.source {
                            pill(ui, &format!("Source: {source}"), MUTED);
                        }
                        if let Some(eps) = m.total_episodes {
                            pill(ui, &format!("{eps} ep(s)"), MUTED);
                        }
                    });
                    if !m.genres.is_empty() || !m.studios.is_empty() {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            if !m.genres.is_empty() {
                                ui.label(egui::RichText::new("Genres").size(12.0).color(MUTED));
                                for g in m.genres.iter().take(10) {
                                    pill(ui, g, ACCENT);
                                }
                                if m.genres.len() > 10 {
                                    pill(ui, &format!("+{}", m.genres.len() - 10), MUTED);
                                }
                            }
                            if !m.studios.is_empty() {
                                ui.add_space(8.0);
                                ui.label(egui::RichText::new("Studio / Network").size(12.0).color(MUTED));
                                let shown = m.studios.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
                                let more = if m.studios.len() > 4 {
                                    format!(" +{}", m.studios.len() - 4)
                                } else {
                                    String::new()
                                };
                                ui.label(egui::RichText::new(format!("{shown}{more}")).size(12.5).color(TEXT))
                                    .on_hover_text(m.studios.join(", "));
                            }
                        });
                    }
                    let has_links = m.mal_url.is_some()
                        || m.page_url.is_some()
                        || m.mal_id.is_some()
                        || m.anilist_id.is_some()
                        || m.imdb_id.is_some();
                    if has_links {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            if let Some(url) = &m.mal_url {
                                if ghost_button(ui, "MyAnimeList ↗")
                                    .on_hover_text(url)
                                    .clicked()
                                {
                                    open_url(url);
                                }
                            }
                            if let Some(url) = &m.page_url {
                                let label = format!("{} page ↗", m.provider.label());
                                if ghost_button(ui, &label).on_hover_text(url).clicked() {
                                    open_url(url);
                                }
                            }
                            let mut ids: Vec<String> = Vec::new();
                            if let Some(id) = m.mal_id {
                                ids.push(format!("MAL #{id}"));
                            }
                            if let Some(id) = m.anilist_id {
                                ids.push(format!("AniList #{id}"));
                            }
                            if let Some(id) = m.tvdb_id {
                                ids.push(format!("TVDB #{id}"));
                            }
                            if let Some(id) = m.tmdb_id {
                                ids.push(format!("TMDB #{id}"));
                            }
                            if let Some(id) = &m.imdb_id {
                                ids.push(format!("IMDb {id}"));
                            }
                            if !ids.is_empty() {
                                ui.label(egui::RichText::new(ids.join(" · ")).size(11.5).color(MUTED));
                            }
                        });
                    }
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ghost_button(ui, "Refresh from provider").clicked() {
                        let res = SearchResult {
                            provider: m.provider,
                            remote_id: m.remote_id,
                            name: m.name.clone(),
                            year: m.year,
                            kind: m.kind,
                            overview: m.overview.clone(),
                            extra: String::new(),
                            tvdb_id: m.tvdb_id,
                            tmdb_id: m.tmdb_id,
                            poster_url: m.poster_url.clone(),
                        };
                        self.start_match(&ctx, show_id, res, true);
                    }
                    if ghost_button(ui, "Unmatch").clicked() {
                        show.matched = None;
                        *write_back = true;
                        self.search.expanded = false;
                        self.search.results.clear();
                        self.search.searched = false;
                        self.search.error = None;
                        self.search.show_id = Some(show_id);
                        self.search.query = show.guess_title.clone();
                    }
                    if ghost_button(
                        ui,
                        if self.search.expanded {
                            "Hide search"
                        } else {
                            "Pick a different match"
                        },
                    )
                    .clicked()
                    {
                        self.search.expanded = !self.search.expanded;
                        if self.search.expanded && self.search.query.trim().is_empty() {
                            self.search.query = show.guess_title.clone();
                        }
                    }
                });
                if self.search.expanded {
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);
                    self.search_ui(ui, show);
                }
            } else {
                ui.label(
                    egui::RichText::new(format!(
                        "Folder name suggests: \"{}\". Search a provider and pick the right show.",
                        show.guess_title
                    ))
                    .size(13.0)
                    .color(MUTED),
                );
                ui.add_space(8.0);
                self.search_ui(ui, show);
            }
        });
    }

    fn search_ui(&mut self, ui: &mut egui::Ui, show: &mut ShowItem) {
        let ctx = ui.ctx().clone();
        let show_id = show.id;
        if self.search.show_id != Some(show_id) {
            let kind = show.kind_or_guess();
            self.search = crate::app::SearchState {
                show_id: Some(show_id),
                query: show.guess_title.clone(),
                expanded: show.matched.is_some(),
                provider: default_provider_for(kind, &self.lib.settings),
                ..Default::default()
            };
            self.tmdb_tv_mode = kind != MediaKind::Movie;
        }

        let prev_provider = self.search.provider;
        let mut search_clicked = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("Title").size(12.5).color(MUTED));
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.search.query)
                    .desired_width(280.0)
                    .hint_text("Show or movie title"),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                search_clicked = true;
            }
            ui.label(egui::RichText::new("Source").size(12.5).color(MUTED));
            egui::ComboBox::from_id_salt("provider_combo")
                .selected_text(self.search.provider.label())
                .width(155.0)
                .show_ui(ui, |ui| {
                    for p in [Provider::Tvmaze, Provider::AniList, Provider::Tvdb, Provider::Tmdb] {
                        let label = if p.needs_key(&self.lib.settings) {
                            format!("{} (API key needed)", p.label())
                        } else {
                            p.label().to_string()
                        };
                        ui.selectable_value(&mut self.search.provider, p, label);
                    }
                });
            if self.search.provider == Provider::Tmdb {
                egui::ComboBox::from_id_salt("tmdb_mode_combo")
                    .selected_text(if self.tmdb_tv_mode { "TV shows" } else { "Movies" })
                    .width(95.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.tmdb_tv_mode, false, "Movies");
                        ui.selectable_value(&mut self.tmdb_tv_mode, true, "TV shows");
                    });
            }
            if ui
                .add_enabled(
                    !self.search.busy,
                    egui::Button::new(egui::RichText::new("Search").color(DARK_TEXT).strong().size(13.5))
                        .fill(ACCENT)
                        .corner_radius(egui::CornerRadius::same(8)),
                )
                .clicked()
            {
                search_clicked = true;
            }
            if self.search.busy {
                ui.spinner();
                ui.label(
                    egui::RichText::new(format!("Searching {}…", self.search.provider.label()))
                        .size(12.5)
                        .color(MUTED),
                );
            }
        });
        if self.search.provider != prev_provider {
            self.search.results.clear();
            self.search.searched = false;
            self.search.error = None;
        }
        if self.search.provider.needs_key(&self.lib.settings) {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(format!(
                    "{} needs a free API key — add it in Settings. TVmaze and AniList work without a key.",
                    self.search.provider.label()
                ))
                .size(12.5)
                .color(WARN),
            );
        }
        if let Some(err) = &self.search.error {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(err).size(12.5).color(ERR));
        }
        if search_clicked && !self.search.busy {
            self.spawn_search(&ctx);
        }

        let results = self.search.results.clone();
        if !results.is_empty() {
            ui.add_space(8.0);
            for r in &results {
                if let Some(url) = &r.poster_url {
                    self.request_poster(&ctx, url);
                }
            }
            if self.search.provider == Provider::Tmdb && self.tmdb_tv_mode {
                muted(ui, "Tip: TMDB TV results provide episodes; TheTVDB is usually richer for TV.");
            }
            let mut chosen: Option<SearchResult> = None;
            for r in &results {
                egui::Frame::new()
                    .fill(CARD_HI)
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let _ = self.poster(ui, r.poster_url.as_deref(), &r.name, 46.0, 68.0);
                            ui.vertical(|ui| {
                                ui.set_max_width((ui.available_width() - 110.0).max(200.0));
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(egui::RichText::new(&r.name).strong().size(14.5).color(TEXT));
                                    if let Some(y) = r.year {
                                        ui.label(egui::RichText::new(format!("({y})")).size(13.0).color(MUTED));
                                    }
                                    pill(ui, kind_label(r.kind), kind_color(r.kind));
                                });
                                ui.label(egui::RichText::new(&r.extra).size(12.0).color(MUTED));
                                if !r.overview.is_empty() {
                                    ui.add(
                                        egui::Label::new(egui::RichText::new(&r.overview).size(12.5).color(MUTED))
                                            .truncate(),
                                    );
                                }
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if primary_button(ui, "Use this").clicked() {
                                    chosen = Some(r.clone());
                                }
                            });
                        });
                    });
                ui.add_space(4.0);
            }
            if let Some(r) = chosen {
                self.start_match(&ctx, show_id, r, false);
                self.search.expanded = false;
            }
        } else if self.search.searched && !self.search.busy && self.search.error.is_none() {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("No results. Try a shorter title, or the romanised / English alternative.")
                    .size(13.0)
                    .color(MUTED),
            );
        }
    }

    fn movie_card(&mut self, ui: &mut egui::Ui, show: &mut ShowItem, changed: &mut bool) {
        let auto_name = show.display_name().to_string();
        card(ui, |ui| {
            section_label(ui, "Movie file");
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(
                    "A movie is renamed to its title and year. Type a title in \"Title override\" to replace the automatic title for that file.",
                )
                .size(12.5)
                .color(MUTED),
            );
            ui.add_space(6.0);
            egui::Grid::new(("movie_files", show.id))
                .num_columns(4)
                .striped(true)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    for h in ["Use", "Title override (empty = automatic)", "File on disk", "Size"] {
                        ui.label(egui::RichText::new(h).size(11.0).color(MUTED));
                    }
                    ui.end_row();
                    for f in &mut show.files {
                        if ui.checkbox(&mut f.include, "").changed() {
                            *changed = true;
                        }
                        let mut text = f.title_override.clone().unwrap_or_default();
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut text)
                                .hint_text(auto_name.as_str())
                                .desired_width(320.0),
                        );
                        if resp.changed() {
                            f.title_override = if text.trim().is_empty() { None } else { Some(text) };
                            *changed = true;
                        }
                        let file_name = f
                            .path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default();
                        let codec = f.media_info.as_ref().and_then(|m| m.video_codec.as_deref());
                        ui.allocate_ui_with_layout(
                            egui::vec2(460.0, 22.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                if let Some(codec) = codec {
                                    pill(ui, codec, ACCENT).on_hover_text(format!("Video codec: {codec}"));
                                }
                                ui.add(
                                    egui::Label::new(egui::RichText::new(&file_name).monospace().size(12.0).color(TEXT))
                                        .truncate(),
                                )
                                .on_hover_text(f.path.display().to_string());
                            },
                        );
                        ui.label(egui::RichText::new(f.size_label()).size(12.0).color(MUTED));
                        ui.end_row();
                    }
                });
        });
    }

    fn episodes_card(&mut self, ui: &mut egui::Ui, show: &mut ShowItem, changed: &mut bool) {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                section_label(ui, "Episodes on disk");
                ui.label(
                    egui::RichText::new(format!("· {} file(s)", show.files.len()))
                        .size(12.0)
                        .color(MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ghost_button(ui, "Reset numbering")
                        .on_hover_text("Forget manual S/E changes and re-parse the file names")
                        .clicked()
                    {
                        reset_numbering(show);
                        *changed = true;
                    }
                    if ghost_button(ui, "Renumber 1..n")
                        .on_hover_text("Renumber each season sequentially from 1 (marks numbers as manual)")
                        .clicked()
                    {
                        renumber_sequential(show);
                        *changed = true;
                    }
                    if show.matched.is_some() && show.files.iter().any(|f| f.parsed.absolute) {
                        if ghost_button(ui, "Auto-map #s")
                            .on_hover_text(
                                "Map absolute episode numbers (anime style) to season/episode using the matched episode list",
                            )
                            .clicked()
                        {
                            auto_map_absolute(show, true);
                            *changed = true;
                        }
                    }
                });
            });
            ui.add_space(2.0);
            ui.label(
                egui::RichText::new(
                    "Season and episode numbers are editable (drag or click to type). Titles: type in the box to override the metadata title, or leave it empty to use the automatic title.",
                )
                .size(12.5)
                .color(MUTED),
            );
            ui.add_space(6.0);

            let mut seasons: Vec<Option<u32>> = show.files.iter().map(|f| show.effective(f).0).collect();
            seasons.sort();
            seasons.dedup();

            for season in seasons {
                let indices: Vec<usize> = show
                    .files
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| show.effective(f).0 == season)
                    .map(|(i, _)| i)
                    .collect();
                let header_label = match season {
                    Some(0) => "Specials".to_string(),
                    Some(s) => format!("Season {s}"),
                    None => "Needs numbering".to_string(),
                };
                let mut summary = format!("{} file(s)", indices.len());
                if let (Some(m), Some(s)) = (&show.matched, season) {
                    let total = m.episodes.iter().filter(|e| e.season == s).count();
                    let have = indices
                        .iter()
                        .filter(|&&i| {
                            let f = &show.files[i];
                            f.episode.map(|e| m.has_episode(s, e)).unwrap_or(false)
                        })
                        .count();
                    if total > 0 {
                        summary.push_str(&format!(" · {have}/{total} in metadata"));
                    }
                }

                egui::CollapsingHeader::new(
                    egui::RichText::new(format!("{header_label}    ·    {summary}"))
                        .strong()
                        .size(14.5)
                        .color(TEXT),
                )
                .id_salt(("season", show.id, season))
                .default_open(true)
                .show(ui, |ui| {
                    let all_included = indices.iter().all(|&i| show.files[i].include);
                    let any_included = indices.iter().any(|&i| show.files[i].include);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!all_included, egui::Button::new(egui::RichText::new("Use all").size(11.5).color(if all_included { MUTED } else { TEXT })).fill(egui::Color32::TRANSPARENT).stroke(egui::Stroke::new(1.0, BORDER)).corner_radius(egui::CornerRadius::same(6)))
                            .clicked()
                        {
                            for &i in &indices {
                                show.files[i].include = true;
                            }
                            *changed = true;
                        }
                        if ui
                            .add_enabled(any_included, egui::Button::new(egui::RichText::new("Use none").size(11.5).color(if any_included { TEXT } else { MUTED })).fill(egui::Color32::TRANSPARENT).stroke(egui::Stroke::new(1.0, BORDER)).corner_radius(egui::CornerRadius::same(6)))
                            .clicked()
                        {
                            for &i in &indices {
                                show.files[i].include = false;
                            }
                            *changed = true;
                        }
                    });
                    ui.add_space(2.0);
                    egui::Grid::new(("episodes", show.id, season))
                        .num_columns(6)
                        .striped(true)
                        .spacing([10.0, 6.0])
                        .show(ui, |ui| {
                            for h in ["Use", "S", "E", "Title override (empty = automatic)", "File on disk", "Size"] {
                                ui.label(egui::RichText::new(h).size(11.0).color(MUTED));
                            }
                            ui.end_row();

                            for &i in &indices {
                                let f = &mut show.files[i];
                                let s_eff = f.season.or(f.parsed.season);
                                let e_eff = f.episode;
                                let parsed_abs_num = if f.parsed.absolute && f.season.is_none() {
                                    f.parsed.episode
                                } else {
                                    None
                                };

                                if ui
                                    .checkbox(&mut f.include, "")
                                    .on_hover_text("Include this file in rename previews")
                                    .changed()
                                {
                                    *changed = true;
                                }

                                // Season
                                let mut sval = s_eff.unwrap_or(0);
                                if ui
                                    .add_sized(
                                        [44.0, 24.0],
                                        egui::DragValue::new(&mut sval).range(0..=999).speed(1.0),
                                    )
                                    .on_hover_text("Season number (0 = specials)")
                                    .changed()
                                {
                                    f.season = Some(sval);
                                    f.manual = true;
                                    *changed = true;
                                }

                                // Episode
                                let mut eval = e_eff.unwrap_or(0);
                                if ui
                                    .add_sized(
                                        [52.0, 24.0],
                                        egui::DragValue::new(&mut eval).range(0..=9999).speed(1.0),
                                    )
                                    .on_hover_text("Episode number")
                                    .changed()
                                {
                                    f.episode = if eval == 0 { None } else { Some(eval) };
                                    f.manual = true;
                                    *changed = true;
                                }

                                // Title override
                                let auto_title = show
                                    .matched
                                    .as_ref()
                                    .and_then(|m| match (s_eff, e_eff) {
                                        (Some(s), Some(e)) => m.episode_title(s, e).map(|t| t.to_string()),
                                        _ => None,
                                    })
                                    .or_else(|| f.parsed.episode_title_hint.clone())
                                    .unwrap_or_default();
                                let hint = if auto_title.is_empty() {
                                    "(no title)".to_string()
                                } else {
                                    auto_title.clone()
                                };
                                let mut override_text = f.title_override.clone().unwrap_or_default();
                                let mut resp = ui.add(
                                    egui::TextEdit::singleline(&mut override_text)
                                        .hint_text(hint)
                                        .desired_width(250.0),
                                );
                                if !auto_title.is_empty() {
                                    resp = resp.on_hover_text(format!("Automatic title: {auto_title}"));
                                }
                                if resp.changed() {
                                    f.title_override = if override_text.trim().is_empty() {
                                        None
                                    } else {
                                        Some(override_text)
                                    };
                                    *changed = true;
                                }

                                // File column (wider, with video codec next to the name)
                                let file_name = f
                                    .path
                                    .file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_default();
                                let codec = f.media_info.as_ref().and_then(|m| m.video_codec.as_deref());
                                ui.allocate_ui_with_layout(
                                    egui::vec2(460.0, 22.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        if let Some(n) = parsed_abs_num {
                                            pill(ui, &format!("abs #{n}"), ACCENT);
                                        }
                                        if e_eff.is_none() {
                                            pill(ui, "no episode #", WARN);
                                        } else if let (Some(m), Some(s), Some(e)) = (&show.matched, s_eff, e_eff) {
                                            if !m.has_episode(s, e) {
                                                pill(ui, "not in metadata", WARN);
                                            }
                                        }
                                        if let Some(codec) = codec {
                                            pill(ui, codec, ACCENT).on_hover_text(format!("Video codec: {codec}"));
                                        }
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&file_name).monospace().size(12.0).color(TEXT),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(f.path.display().to_string());
                                    },
                                );
                                ui.label(egui::RichText::new(f.size_label()).size(12.0).color(MUTED));
                                ui.end_row();
                            }
                        });

                    // Missing episodes for this season
                    if let (Some(m), Some(s)) = (&show.matched, season) {
                        let total = m.episodes.iter().filter(|e| e.season == s).count();
                        if total > 0 {
                            let have_numbers: Vec<u32> = show
                                .files
                                .iter()
                                .filter(|f| f.season.or(f.parsed.season) == Some(s))
                                .filter_map(|f| f.episode)
                                .collect();
                            let missing: Vec<u32> = m
                                .episodes
                                .iter()
                                .filter(|e| e.season == s && !have_numbers.contains(&e.number))
                                .map(|e| e.number)
                                .collect();
                            ui.add_space(4.0);
                            if missing.is_empty() {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "✓ You have every episode of {header_label} ({total}/{total})."
                                    ))
                                    .size(12.5)
                                    .color(OK),
                                );
                            } else {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{} has {} of {} episodes. Missing ({}):",
                                            header_label,
                                            total - missing.len(),
                                            total,
                                            missing.len()
                                        ))
                                        .size(12.5)
                                        .color(WARN)
                                        .strong(),
                                    );
                                    for n in missing.iter().take(60) {
                                        let title = m.episode_title(s, *n).unwrap_or("").to_string();
                                        let lbl = ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(format!("E{n:02}")).size(12.0).color(WARN),
                                            )
                                            .sense(egui::Sense::hover()),
                                        );
                                        if !title.is_empty() {
                                            lbl.on_hover_text(format!("E{n:02} — {title}"));
                                        }
                                    }
                                    if missing.len() > 60 {
                                        ui.label(
                                            egui::RichText::new(format!("… +{} more", missing.len() - 60))
                                                .size(12.0)
                                                .color(WARN),
                                        );
                                    }
                                });
                            }
                        }
                    }
                });
            }

            // Files that do not match any metadata episode.
            if let Some(m) = &show.matched {
                let extra: Vec<String> = show
                    .files
                    .iter()
                    .filter_map(|f| {
                        let s = f.season.or(f.parsed.season)?;
                        let e = f.episode?;
                        if !m.has_episode(s, e) {
                            let name = f.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                            Some(format!("S{s:02}E{e:02} ({name})"))
                        } else {
                            None
                        }
                    })
                    .collect();
                if !extra.is_empty() {
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(format!(
                            "Not found in the matched metadata: {}",
                            extra.join(", ")
                        ))
                        .size(12.5)
                        .color(WARN),
                    );
                }
            }

            // Season coverage when not matched.
            if show.matched.is_none() {
                ui.add_space(8.0);
                muted(
                    ui,
                    "Match this show to metadata to see episode titles, missing episodes and proper Kodi names.",
                );
            }
        });
    }
}
