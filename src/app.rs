//! Application state, background task plumbing and the main window frame.

use crate::audio;
use crate::metadata::{self, SearchResult};
use crate::model::*;
use crate::persist;
use crate::rename::{self, Plan};
use crate::scan;
use crate::ui_common::*;
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Library,
    Rename,
    Cleanup,
    Collection,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Ok,
    Error,
    Info,
}

/// Result of cleaning the audio tracks of one video file.
pub struct AudioJobResult {
    pub show_id: Id,
    pub path: PathBuf,
    pub outcome: Result<audio::CleanOutcome, String>,
}

struct AudioJob {
    show_id: Id,
    path: PathBuf,
    keep_languages: Vec<String>,
    keep_unknown: bool,
}

pub enum TaskMsg {
    Search {
        show_id: Option<Id>,
        provider: Provider,
        result: Result<Vec<SearchResult>, String>,
    },
    Match {
        show_id: Id,
        result: Result<Box<MatchInfo>, String>,
    },
    Scanned {
        result: Result<Vec<ShowItem>, String>,
    },
    Poster {
        url: String,
        result: Result<(usize, usize, Vec<u8>), String>,
    },
    AudioProgress {
        current: usize,
        total: usize,
        name: String,
    },
    AudioDone {
        results: Vec<AudioJobResult>,
    },
    /// Results of the background ffprobe / folder-size inspection, cached in library.json.
    MediaInfo {
        show_ids: Vec<Id>,
        files: Vec<(Id, PathBuf, CachedMediaInfo)>,
        disk_sizes: Vec<(Id, CachedDiskSize)>,
        missing: Vec<(Id, PathBuf)>,
        forced: bool,
        rescan_name: Option<String>,
    },
}

pub struct SearchState {
    pub show_id: Option<Id>,
    pub query: String,
    pub provider: Provider,
    pub results: Vec<SearchResult>,
    pub error: Option<String>,
    pub searched: bool,
    pub busy: bool,
    pub expanded: bool,
}

impl Default for SearchState {
    fn default() -> Self {
        Self {
            show_id: None,
            query: String::new(),
            provider: Provider::Tvmaze,
            results: Vec::new(),
            error: None,
            searched: false,
            busy: false,
            expanded: false,
        }
    }
}

/// Which shows a rename preview is built for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlanScope {
    /// Only the show currently selected in the sidebar.
    Show,
    /// Every show that still has something to rename.
    Uncleaned,
    /// Every non-ignored show.
    All,
}

/// Which shows an audio-cleanup preview is built for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CleanupScope {
    Show,
    All,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BrowserTarget {
    AddRoot,
    ExportDir,
}

pub struct FolderBrowser {
    pub current: PathBuf,
    pub path_input: String,
    pub entries: Vec<PathBuf>,
    pub error: Option<String>,
    pub target: BrowserTarget,
}

struct MediaScanWork {
    show_id: Id,
    dir: PathBuf,
    files: usize,
    video_bytes: u64,
    forced: bool,
    /// Files whose cached media info is missing or stale, with their current stamp.
    probe: Vec<(PathBuf, u64, Option<u128>)>,
}

impl FolderBrowser {
    pub fn new(start: PathBuf, target: BrowserTarget) -> Self {
        let mut b = Self {
            current: start,
            path_input: String::new(),
            entries: Vec::new(),
            error: None,
            target,
        };
        b.go_to(b.current.clone());
        b
    }

    pub fn go_to(&mut self, path: PathBuf) {
        match std::fs::read_dir(&path) {
            Ok(rd) => {
                let mut dirs: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .filter(|p| {
                        p.file_name()
                            .map(|n| !n.to_string_lossy().starts_with('.'))
                            .unwrap_or(true)
                    })
                    .collect();
                dirs.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
                self.entries = dirs;
                self.current = path.clone();
                self.path_input = path.display().to_string();
                self.error = None;
            }
            Err(e) => {
                self.error = Some(format!("Cannot open {}: {e}", path.display()));
            }
        }
    }
}

/// Sort order for the library sidebar.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    Name,
    UnmatchedFirst,
    MissingFirst,
}

impl SortOrder {
    pub fn label(self) -> &'static str {
        match self {
            SortOrder::Name => "A–Z",
            SortOrder::UnmatchedFirst => "Unmatched first",
            SortOrder::MissingFirst => "Missing eps first",
        }
    }
}

pub struct KuratorApp {
    pub lib: Library,
    pub tab: Tab,
    pub selected: Option<Id>,
    pub filter: String,
    pub only_unmatched: bool,
    pub kind_filter: Option<MediaKind>,
    pub sort_order: SortOrder,
    pub search: SearchState,
    pub tmdb_tv_mode: bool,
    pub matching: HashSet<Id>,

    tx: Sender<TaskMsg>,
    rx: Receiver<TaskMsg>,
    pub busy: usize,

    pub status: Option<(String, StatusKind)>,
    pub saved_at: Option<String>,
    pub dirty: bool,
    pub report_dirty: bool,
    report_cache: String,

    pub plan: Plan,
    pub plan_built: bool,
    pub plan_dirty: bool,
    pub plan_scope: PlanScope,
    pub show_apply_confirm: bool,
    pub show_forget_confirm: bool,
    pub show_remove_confirm: Option<Id>,

    pub cleanup: audio::CleanupPlan,
    pub cleanup_built: bool,
    pub cleanup_dirty: bool,
    pub cleanup_scope: CleanupScope,
    pub show_cleanup_confirm: bool,
    pub show_language_picker: bool,
    pub language_picker_selection: HashSet<String>,
    pub language_picker_filter: String,
    pub language_picker_custom: String,
    pub language_picker_error: Option<String>,

    pub browser: Option<FolderBrowser>,
    pub export_path: String,

    /// Decoded poster textures keyed by poster URL.
    pub posters: HashMap<String, egui::TextureHandle>,
    /// Poster URLs already requested (loaded successfully or not).
    poster_tried: HashSet<String>,

    /// Show ids currently being inspected in the background (ffprobe + folder size).
    media_scan_inflight: HashSet<Id>,
    /// Show ids whose cached media info was invalidated by an explicit Rescan show.
    media_scan_forced: HashSet<Id>,
}

impl KuratorApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_style(&cc.egui_ctx);
        let lib = persist::load_library();
        let (tx, rx) = channel();
        let selected = lib.shows.first().map(|s| s.id);
        let mut search = SearchState {
            show_id: selected,
            ..Default::default()
        };
        let mut tmdb_tv_mode = false;
        if let Some(show) = selected.and_then(|id| lib.show(id)) {
            search.query = show.guess_title.clone();
            let kind = show.kind_or_guess();
            search.provider = default_provider_for(kind, &lib.settings);
            tmdb_tv_mode = kind != MediaKind::Movie;
        }
        let mut app = Self {
            lib,
            tab: Tab::Library,
            selected,
            filter: String::new(),
            only_unmatched: false,
            kind_filter: None,
            sort_order: SortOrder::Name,
            search,
            tmdb_tv_mode,
            matching: HashSet::new(),
            tx,
            rx,
            busy: 0,
            status: None,
            saved_at: None,
            dirty: false,
            report_dirty: true,
            report_cache: String::new(),
            plan: Plan::default(),
            plan_built: false,
            plan_dirty: false,
            plan_scope: PlanScope::Show,
            show_apply_confirm: false,
            show_forget_confirm: false,
            show_remove_confirm: None,
            cleanup: audio::CleanupPlan::default(),
            cleanup_built: false,
            cleanup_dirty: false,
            cleanup_scope: CleanupScope::Show,
            show_cleanup_confirm: false,
            show_language_picker: false,
            language_picker_selection: HashSet::new(),
            language_picker_filter: String::new(),
            language_picker_custom: String::new(),
            language_picker_error: None,
            browser: None,
            export_path: persist::reports_dir().join("collection-report.txt").display().to_string(),
            posters: HashMap::new(),
            poster_tried: HashSet::new(),
            media_scan_inflight: HashSet::new(),
            media_scan_forced: HashSet::new(),
        };
        // Use any media info already stored in library.json, and inspect missing files
        // in the background so opening a show never blocks on ffprobe.
        app.ensure_media_info(&cc.egui_ctx, None);
        if !app.lib.roots.is_empty() {
            app.start_scan(&cc.egui_ctx);
        }
        app
    }

    pub fn set_ok(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), StatusKind::Ok));
    }

    pub fn set_info(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), StatusKind::Info));
    }

    pub fn set_error(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), StatusKind::Error));
    }

    pub fn select_show(&mut self, id: Option<Id>) {
        if self.selected != id {
            self.selected = id;
            let info = id
                .and_then(|i| self.lib.show(i))
                .map(|s| (s.guess_title.clone(), s.kind_or_guess()));
            self.search = SearchState::default();
            self.search.show_id = id;
            if let Some((title, kind)) = info {
                self.search.query = title;
                self.search.provider = default_provider_for(kind, &self.lib.settings);
                self.tmdb_tv_mode = kind != MediaKind::Movie;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Background tasks
    // -----------------------------------------------------------------------

    pub fn start_scan(&mut self, ctx: &egui::Context) {
        let roots = self.lib.roots.clone();
        if roots.is_empty() {
            return;
        }
        let root_kinds = self.lib.root_kinds.clone();
        let settings = self.lib.settings.clone();
        self.busy += 1;
        self.set_info("Scanning library…");
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let scanned = scan::scan_library_with_kinds(&roots, &root_kinds, &settings);
            let _ = tx.send(TaskMsg::Scanned { result: Ok(scanned) });
            ctx.request_repaint();
        });
    }

    pub fn spawn_search(&mut self, ctx: &egui::Context) {
        let q = self.search.query.trim().to_string();
        if q.is_empty() {
            self.search.error = Some("Type a title to search for.".into());
            self.search.searched = true;
            self.search.results.clear();
            return;
        }
        let provider = self.search.provider;
        if provider.needs_key(&self.lib.settings) {
            self.search.error = Some(format!(
                "{} needs an API key. Add it in Settings, or pick TVmaze / AniList (no key needed).",
                provider.label()
            ));
            self.search.searched = true;
            self.search.results.clear();
            return;
        }
        let year = self.search.show_id.and_then(|id| self.lib.show(id)).and_then(|s| s.guess_year);
        let settings = self.lib.settings.clone();
        let tmdb_tv = self.tmdb_tv_mode;
        self.search.busy = true;
        self.search.error = None;
        self.search.results.clear();
        self.search.searched = false;
        self.busy += 1;
        let tx = self.tx.clone();
        let show_id = self.search.show_id;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = metadata::search(provider, &q, year, &settings, tmdb_tv);
            let _ = tx.send(TaskMsg::Search { show_id, provider, result });
            ctx.request_repaint();
        });
    }

    /// Fetch (or load from cache) the episode list for a search result and match it.
    pub fn start_match(&mut self, ctx: &egui::Context, show_id: Id, result: SearchResult, refresh: bool) {
        if !refresh {
            if let Some(cached) = persist::load_cached_match(result.provider, result.remote_id) {
                let name = cached.name.clone();
                let count = cached.episodes.len();
                self.apply_match(show_id, cached);
                self.set_ok(format!("Matched to {name} ({count} episodes in metadata, from cache)."));
                return;
            }
        }
        let settings = self.lib.settings.clone();
        self.matching.insert(show_id);
        self.busy += 1;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = metadata::fetch_match(&result, &settings).map(Box::new);
            let _ = tx.send(TaskMsg::Match { show_id, result });
            ctx.request_repaint();
        });
    }

    fn poll_tasks(&mut self, ctx: &egui::Context) {
        loop {
            match self.rx.try_recv() {
                Ok(TaskMsg::Search { show_id, provider, result }) => {
                    self.busy = self.busy.saturating_sub(1);
                    if self.search.show_id == show_id && self.search.provider == provider {
                        self.search.busy = false;
                        self.search.searched = true;
                        match result {
                            Ok(r) => {
                                self.search.results = r;
                                self.search.error = None;
                            }
                            Err(e) => {
                                self.search.results.clear();
                                self.search.error = Some(e);
                            }
                        }
                    }
                }
                Ok(TaskMsg::Match { show_id, result }) => {
                    self.busy = self.busy.saturating_sub(1);
                    self.matching.remove(&show_id);
                    match result {
                        Ok(m) => {
                            let m = *m;
                            persist::store_cached_match(&m);
                            let name = m.name.clone();
                            let count = m.episodes.len();
                            self.apply_match(show_id, m);
                            self.set_ok(format!("Matched to {name} ({count} episodes in metadata)."));
                        }
                        Err(e) => self.set_error(format!("Metadata lookup failed: {e}")),
                    }
                }
                Ok(TaskMsg::Poster { url, result }) => {
                    if let Ok((w, h, rgba)) = result {
                        if w > 0 && h > 0 && rgba.len() == w * h * 4 {
                            let image = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
                            let handle = ctx.load_texture(format!("poster:{url}"), image, egui::TextureOptions::LINEAR);
                            self.posters.insert(url, handle);
                        }
                    }
                }
                Ok(TaskMsg::AudioProgress { current, total, name }) => {
                    self.set_info(format!("Cleaning audio tracks {current}/{total}: {name}"));
                }
                Ok(TaskMsg::AudioDone { results }) => {
                    self.busy = self.busy.saturating_sub(1);
                    let mut cleaned = 0usize;
                    let mut kept_total = 0usize;
                    let mut ignored = 0usize;
                    let mut ignored_reason = String::new();
                    let mut removed_total = 0usize;
                    let mut failures: Vec<String> = Vec::new();
                    let mut rescan_shows: Vec<Id> = Vec::new();
                    for r in results {
                        match r.outcome {
                            Ok(audio::CleanOutcome::Cleaned { removed, kept }) => {
                                cleaned += 1;
                                removed_total += removed.len();
                                kept_total += kept.len();
                                let new_stamp = file_stamp(&r.path);
                                if let Some(show) = self.lib.show_mut(r.show_id) {
                                    show.disk_size = None;
                                    if let Some(f) = show.files.iter_mut().find(|f| f.path == r.path) {
                                        if let Some((sz, mtime)) = new_stamp {
                                            f.size = sz;
                                            f.media_info = Some(CachedMediaInfo {
                                                size: sz,
                                                mtime,
                                                video_codec: f.media_info.as_ref().and_then(|m| m.video_codec.clone()),
                                                audio_languages: kept.clone(),
                                            });
                                        } else {
                                            f.media_info = None;
                                        }
                                    }
                                    if !rescan_shows.contains(&r.show_id) {
                                        rescan_shows.push(r.show_id);
                                    }
                                }
                            }
                            Ok(audio::CleanOutcome::Ignored(reason)) => {
                                ignored += 1;
                                if ignored_reason.is_empty() {
                                    ignored_reason = reason;
                                }
                            }
                            Err(e) => {
                                let fname = r
                                    .path
                                    .file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_else(|| r.path.display().to_string());
                                failures.push(format!("{fname}: {e}"));
                            }
                        }
                    }
                    self.dirty = true;
                    self.report_dirty = true;
                    self.plan_dirty = true;
                    self.cleanup_dirty = true;
                    let ignored_txt = if ignored > 0 && !ignored_reason.is_empty() {
                        format!("{ignored} ignored ({ignored_reason})")
                    } else {
                        format!("{ignored} ignored")
                    };
                    if failures.is_empty() {
                        self.set_ok(format!(
                            "Cleaned audio in {cleaned} file(s) (removed {removed_total} track(s), kept {kept_total}); {ignored_txt}."
                        ));
                    } else {
                        let first = failures.first().cloned().unwrap_or_default();
                        self.set_error(format!(
                            "Cleaned audio in {cleaned} file(s) (removed {removed_total} track(s), kept {kept_total}); {ignored_txt}; {} failed — {first}",
                            failures.len()
                        ));
                    }
                }
                Ok(TaskMsg::MediaInfo {
                    show_ids,
                    files,
                    disk_sizes,
                    missing,
                    forced,
                    rescan_name,
                }) => {
                    self.busy = self.busy.saturating_sub(1);
                    for id in &show_ids {
                        self.media_scan_inflight.remove(id);
                        if forced {
                            self.media_scan_forced.remove(id);
                        }
                    }
                    let checked = files.len() + missing.len();
                    for (show_id, path, info) in files {
                        if let Some(show) = self.lib.show_mut(show_id) {
                            if let Some(f) = show.files.iter_mut().find(|f| f.path == path) {
                                f.size = info.size;
                                f.media_info = Some(info);
                            }
                        }
                    }
                    for (show_id, size) in disk_sizes {
                        if let Some(show) = self.lib.show_mut(show_id) {
                            show.disk_size = Some(size);
                        }
                    }
                    for (show_id, path) in &missing {
                        if let Some(show) = self.lib.show_mut(*show_id) {
                            if let Some(f) = show.files.iter_mut().find(|f| &f.path == path) {
                                f.media_info = None;
                            }
                        }
                    }
                    // Persist the inspected info so it is ready on the next launch.
                    self.dirty = true;
                    self.plan_dirty = true;
                    if forced {
                        let name = rescan_name.unwrap_or_else(|| "Show".into());
                        let missing_txt = if missing.is_empty() {
                            String::new()
                        } else {
                            format!("; {} file(s) not found on disk", missing.len())
                        };
                        self.set_ok(format!(
                            "Rescanned \"{name}\": checked {checked} file(s), refreshed codec and languages{missing_txt}."
                        ));
                    }
                    // A forced rescan may have been requested while another job was running.
                    if !self.media_scan_forced.is_empty() {
                        self.ensure_media_info(ctx, None);
                    }
                }
                Ok(TaskMsg::Scanned { result }) => {
                    self.busy = self.busy.saturating_sub(1);
                    match result {
                        Ok(scanned) => {
                            let stats = scan::merge_scan(&mut self.lib, scanned);
                            self.dirty = true;
                            self.report_dirty = true;
                            self.plan_dirty = true;
                            self.cleanup_dirty = true;
                            if let Some(id) = self.selected {
                                if self.lib.show(id).is_none() {
                                    self.selected = None;
                                }
                            }
                            if self.selected.is_none() {
                                let first = self.lib.shows.first().map(|s| s.id);
                                if let Some(s) = first {
                                    self.selected = None;
                                    self.select_show(Some(s));
                                }
                            }
                            let mut extra = String::new();
                            if stats.added > 0 {
                                extra.push_str(&format!(", {} new", stats.added));
                            }
                            if stats.missing > 0 {
                                extra.push_str(&format!(", {} offline", stats.missing));
                            }
                            self.set_ok(format!(
                                "Scan complete: {} show(s), {} file(s){}.",
                                stats.shows, stats.files, extra
                            ));
                            self.ensure_media_info(ctx, None);
                        }
                        Err(e) => self.set_error(format!("Scan failed: {e}")),
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            }
        }
    }

    pub fn apply_match(&mut self, show_id: Id, m: MatchInfo) {
        let root_kind = self
            .lib
            .show(show_id)
            .map(|s| self.lib.root_kind(&s.root))
            .unwrap_or(MediaKind::Unknown);
        if let Some(show) = self.lib.show_mut(show_id) {
            show.kind = show
                .kind_override
                .or_else(|| (root_kind != MediaKind::Unknown).then_some(root_kind))
                .unwrap_or(m.kind);
            show.matched = Some(m);
            show.ignored = false;
            auto_map_absolute(show, false);
            self.dirty = true;
            self.report_dirty = true;
            self.plan_dirty = true;
            self.cleanup_dirty = true;
        }
    }

    pub fn collection_report(&mut self) -> String {
        if self.report_dirty || self.report_cache.is_empty() {
            self.report_cache = persist::build_report(&self.lib);
            self.report_dirty = false;
        }
        self.report_cache.clone()
    }

    pub fn add_root(&mut self, ctx: &egui::Context, path: PathBuf) {
        if !path.is_dir() {
            self.set_error(format!("Not a folder: {}", path.display()));
            return;
        }
        self.lib.add_root(path.clone());
        self.dirty = true;
        self.tab = Tab::Library;
        self.start_scan(ctx);
    }

    /// Start downloading a poster in the background (once per URL).
    pub fn request_poster(&mut self, ctx: &egui::Context, url: &str) {
        let url = url.trim();
        if url.is_empty() || self.posters.contains_key(url) || self.poster_tried.contains(url) {
            return;
        }
        self.poster_tried.insert(url.to_string());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let u = url.to_string();
        std::thread::spawn(move || {
            let result = metadata::fetch_poster_rgba(&u);
            let _ = tx.send(TaskMsg::Poster { url: u, result });
            ctx.request_repaint();
        });
    }

    /// Request posters for every matched show that does not have one loaded yet.
    pub fn ensure_posters(&mut self, ctx: &egui::Context) {
        let urls: Vec<String> = self
            .lib
            .shows
            .iter()
            .filter(|s| !s.ignored)
            .filter_map(|s| s.matched.as_ref().and_then(|m| m.poster_url.clone()))
            .collect();
        for url in urls {
            self.request_poster(ctx, &url);
        }
    }

    /// Jump to the Rename tab with a preview scoped to a single show.
    pub fn preview_show_rename(&mut self, show_id: Id) {
        self.select_show(Some(show_id));
        self.plan_scope = PlanScope::Show;
        self.build_preview();
        self.tab = Tab::Rename;
    }

    /// Jump to the Cleanup tab with a fresh audio-cleanup preview for one show.
    pub fn preview_show_cleanup(&mut self, show_id: Id) {
        self.select_show(Some(show_id));
        self.cleanup_scope = CleanupScope::Show;
        self.build_cleanup_preview();
        self.tab = Tab::Cleanup;
    }

    pub fn is_media_scanning(&self, show_id: Id) -> bool {
        self.media_scan_inflight.contains(&show_id)
    }

    /// Inspect video codecs, audio languages and folder sizes in the background for
    /// files whose cached info is missing or stale, then save it into the library.
    /// Everything with fresh cached info is skipped, so selecting a show is instant.
    pub fn ensure_media_info(&mut self, ctx: &egui::Context, only_show: Option<Id>) {
        let mut work: Vec<MediaScanWork> = Vec::new();
        for show in &self.lib.shows {
            if let Some(id) = only_show {
                if show.id != id {
                    continue;
                }
            } else if show.ignored || show.missing {
                continue;
            }
            if self.media_scan_inflight.contains(&show.id) {
                continue;
            }
            let forced = self.media_scan_forced.contains(&show.id);
            let need_size = forced
                || show
                    .disk_size
                    .as_ref()
                    .map_or(!show.missing, |d| !d.is_fresh(show));
            let mut probe = Vec::new();
            for f in &show.files {
                let fresh = !forced
                    && f.media_info
                        .as_ref()
                        .map_or(false, |m| m.is_fresh(&f.path));
                if !fresh {
                    if let Some((size, mtime)) = file_stamp(&f.path) {
                        probe.push((f.path.clone(), size, mtime));
                    }
                }
            }
            if need_size || !probe.is_empty() {
                work.push(MediaScanWork {
                    show_id: show.id,
                    dir: show.dir.clone(),
                    files: show.files.len(),
                    video_bytes: show.total_size(),
                    forced,
                    probe,
                });
            }
        }
        if work.is_empty() {
            return;
        }
        let show_ids: Vec<Id> = work.iter().map(|w| w.show_id).collect();
        let forced = work.iter().any(|w| w.forced);
        let rescan_name = if forced && show_ids.len() == 1 {
            self.lib.show(show_ids[0]).map(|s| s.display_name().to_string())
        } else {
            None
        };
        for id in &show_ids {
            self.media_scan_inflight.insert(*id);
        }
        self.busy += 1;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut files = Vec::new();
            let mut disk_sizes = Vec::new();
            let mut missing = Vec::new();
            for w in work {
                for (path, size, mtime) in w.probe {
                    match audio::probe(&path) {
                        Ok(media) => files.push((
                            w.show_id,
                            path,
                            CachedMediaInfo {
                                size,
                                mtime,
                                video_codec: media.video_codec,
                                audio_languages: media.audio_languages,
                            },
                        )),
                        Err(_) => {
                            if file_stamp(&path).is_none() {
                                missing.push((w.show_id, path));
                            } else {
                                // Cache an empty result for unreadable files so the
                                // background job does not retry them on every frame.
                                files.push((
                                    w.show_id,
                                    path,
                                    CachedMediaInfo {
                                        size,
                                        mtime,
                                        video_codec: None,
                                        audio_languages: Vec::new(),
                                    },
                                ));
                            }
                        }
                    }
                }
                disk_sizes.push((
                    w.show_id,
                    CachedDiskSize {
                        dir: w.dir.clone(),
                        files: w.files,
                        video_bytes: w.video_bytes,
                        bytes: directory_size(&w.dir),
                    },
                ));
            }
            let _ = tx.send(TaskMsg::MediaInfo {
                show_ids,
                files,
                disk_sizes,
                missing,
                forced,
                rescan_name,
            });
            ctx.request_repaint();
        });
    }

    /// Force a fresh background check of one show's files on disk (codec, audio
    /// languages, size and folder footprint), even when cached info looks valid.
    /// Useful when files were replaced while keeping the same names.
    pub fn rescan_show_media(&mut self, ctx: &egui::Context, show_id: Id) {
        let Some(show) = self.lib.show_mut(show_id) else {
            return;
        };
        if show.missing {
            self.set_error("This show's folder is offline — reconnect it before rescanning.");
            return;
        }
        show.disk_size = None;
        for f in &mut show.files {
            f.media_info = None;
        }
        self.media_scan_forced.insert(show_id);
        self.dirty = true;
        self.set_info("Rescanning show files in the background…");
        self.ensure_media_info(ctx, Some(show_id));
    }

    pub fn build_preview(&mut self) {
        let ids: Vec<Id> = match self.plan_scope {
            PlanScope::All => self
                .lib
                .shows
                .iter()
                .filter(|s| !s.ignored && !s.missing)
                .map(|s| s.id)
                .collect(),
            PlanScope::Uncleaned => self
                .lib
                .shows
                .iter()
                .filter(|s| !s.ignored && !s.missing && rename::show_needs_cleanup(&self.lib, s.id))
                .map(|s| s.id)
                .collect(),
            PlanScope::Show => match self.selected {
                Some(id) => {
                    if self.lib.show(id).map(|s| s.missing || s.ignored).unwrap_or(true) {
                        self.set_error("The selected show is missing/offline or ignored - reconnect the drive or pick another show.");
                        return;
                    }
                    vec![id]
                }
                None => {
                    self.set_error("Select a show first, or switch the scope to 'All uncleaned shows'.");
                    return;
                }
            },
        };
        if ids.is_empty() && self.plan_scope == PlanScope::Uncleaned {
            self.plan = Plan::default();
            self.plan_built = true;
            self.plan_dirty = false;
            self.set_ok("Every show is already clean - nothing to rename.");
            return;
        }
        self.plan = rename::build_plan(&self.lib, &ids);
        self.plan_built = true;
        self.plan_dirty = false;
        let n = self.plan.ops.len();
        let conflicts = self.plan.ops.iter().filter(|o| o.conflict.is_some()).count();
        let skipped = self.plan.skipped.len();
        let mut parts = vec![format!("{n} rename(s) proposed")];
        if conflicts > 0 {
            parts.push(format!("{conflicts} conflict(s)"));
        }
        if skipped > 0 {
            parts.push(format!("{skipped} skipped"));
        }
        self.set_info(format!("Preview built: {}.", parts.join(", ")));
    }

    pub fn apply_current_plan(&mut self) {
        if self.busy > 0 {
            self.show_apply_confirm = false;
            self.set_error("A background task is still running — wait for it to finish before applying.");
            return;
        }
        let ops = self.plan.selected_ops();
        if ops.is_empty() {
            self.set_error("No renames selected.");
            self.show_apply_confirm = false;
            return;
        }
        match rename::apply_plan(&mut self.lib, &ops) {
            Ok(batch) => {
                let n = batch.ops.len();
                self.dirty = true;
                self.plan = Plan::default();
                self.plan_built = false;
                self.plan_dirty = false;
                self.cleanup_dirty = true;
                self.show_apply_confirm = false;
                self.set_ok(format!("Renamed {n} file(s). You can undo this from the Rename tab or Settings."));
            }
            Err(e) => {
                self.show_apply_confirm = false;
                self.plan_dirty = true;
                self.set_error(format!("Rename failed: {e}"));
            }
        }
    }

    /// Build the Cleanup tab's audio preview for the chosen scope.
    pub fn build_cleanup_preview(&mut self) {
        let ids: Vec<Id> = match self.cleanup_scope {
            CleanupScope::All => self
                .lib
                .shows
                .iter()
                .filter(|s| !s.ignored && !s.missing)
                .map(|s| s.id)
                .collect(),
            CleanupScope::Show => match self.selected {
                Some(id) => {
                    if self.lib.show(id).map(|s| s.missing || s.ignored).unwrap_or(true) {
                        self.set_error("The selected show is missing/offline or ignored - reconnect the drive or pick another show.");
                        return;
                    }
                    vec![id]
                }
                None => {
                    self.set_error("Select a show first, or switch the scope to 'All shows'.");
                    return;
                }
            },
        };
        self.cleanup = audio::build_cleanup_plan(&self.lib, &ids);
        self.cleanup_built = true;
        self.cleanup_dirty = false;
        let n = self.cleanup.ops.len();
        let ignored = self.cleanup.ignored.len();
        let warnings = self.cleanup.warnings.len();
        if warnings > 0 {
            self.set_error(format!(
                "Cleanup preview: {}",
                self.cleanup.warnings.first().cloned().unwrap_or_default()
            ));
        } else if n == 0 {
            self.set_ok(format!(
                "No audio cleanup needed - {ignored} file(s) already clean or ignored."
            ));
        } else {
            let mut parts = vec![format!("{n} file(s) to clean")];
            if ignored > 0 {
                parts.push(format!("{ignored} ignored"));
            }
            self.set_info(format!("Cleanup preview built: {}.", parts.join(", ")));
        }
    }

    /// Remove the selected non-kept audio tracks in the background.
    pub fn apply_cleanup(&mut self, ctx: &egui::Context) {
        if self.busy > 0 {
            self.show_cleanup_confirm = false;
            self.set_error("A background task is still running — wait for it to finish before applying.");
            return;
        }
        let ops = self.cleanup.selected_ops();
        if ops.is_empty() {
            self.show_cleanup_confirm = false;
            self.set_error("No audio cleanups selected.");
            return;
        }
        let jobs: Vec<AudioJob> = ops
            .into_iter()
            .map(|a| AudioJob {
                show_id: a.show_id,
                path: a.path,
                keep_languages: a.keep_languages,
                keep_unknown: a.keep_unknown,
            })
            .collect();
        let total = jobs.len();
        self.busy += 1;
        self.cleanup = audio::CleanupPlan::default();
        self.cleanup_built = false;
        self.cleanup_dirty = false;
        self.show_cleanup_confirm = false;
        self.set_info(format!("Cleaning audio tracks in {total} file(s)…"));
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut results = Vec::new();
            for (i, job) in jobs.into_iter().enumerate() {
                let name = job
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| job.path.display().to_string());
                let _ = tx.send(TaskMsg::AudioProgress {
                    current: i + 1,
                    total,
                    name,
                });
                ctx.request_repaint();
                let outcome = audio::clean_file(&job.path, &job.keep_languages, job.keep_unknown);
                results.push(AudioJobResult {
                    show_id: job.show_id,
                    path: job.path,
                    outcome,
                });
            }
            let _ = tx.send(TaskMsg::AudioDone { results });
            ctx.request_repaint();
        });
    }

    pub fn undo_last(&mut self) {
        match rename::undo_last(&mut self.lib) {
            Ok(msg) => {
                self.dirty = true;
                self.plan_dirty = true;
                self.cleanup_dirty = true;
                self.plan = Plan::default();
                self.plan_built = false;
                self.set_ok(msg);
            }
            Err(e) => self.set_error(format!("Undo failed: {e}")),
        }
    }

    pub fn open_browser(&mut self, target: BrowserTarget) {
        let start = match target {
            BrowserTarget::AddRoot => self
                .lib
                .roots
                .last()
                .and_then(|r| r.parent().map(|p| p.to_path_buf()))
                .unwrap_or_else(persist::home_dir),
            BrowserTarget::ExportDir => {
                let p = PathBuf::from(&self.export_path);
                p.parent().filter(|p| p.is_dir()).map(|p| p.to_path_buf()).unwrap_or_else(persist::home_dir)
            }
        };
        self.browser = Some(FolderBrowser::new(start, target));
    }

    // -----------------------------------------------------------------------
    // Frame chrome
    // -----------------------------------------------------------------------

    fn top_bar(&mut self, root: &mut egui::Ui) {
        egui::Panel::top("top_bar")
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::symmetric(16, 10)))
            .show(root, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("KURATOR").size(21.0).strong().color(TEXT));
                    ui.label(egui::RichText::new("collection manager").size(12.0).color(MUTED));
                    ui.add_space(26.0);

                    let mut wanted: Option<Tab> = None;
                    let tabs = [
                        (Tab::Library, "Library".to_string()),
                        (
                            Tab::Rename,
                            if self.plan_built && !self.plan.ops.is_empty() {
                                format!("Rename Preview ({})", self.plan.ops.len())
                            } else {
                                "Rename Preview".to_string()
                            },
                        ),
                        (
                            Tab::Cleanup,
                            if self.cleanup_built && !self.cleanup.ops.is_empty() {
                                format!("Cleanup ({})", self.cleanup.ops.len())
                            } else {
                                "Cleanup".to_string()
                            },
                        ),
                        (Tab::Collection, "Collection".to_string()),
                        (Tab::Settings, "Settings".to_string()),
                    ];
                    for (tab, label) in tabs {
                        let selected = self.tab == tab;
                        let button = egui::Button::new(
                            egui::RichText::new(label)
                                .size(14.0)
                                .strong()
                                .color(if selected { TEXT } else { MUTED }),
                        )
                        .fill(if selected { CARD_HI } else { egui::Color32::TRANSPARENT })
                        .stroke(if selected {
                            egui::Stroke::new(1.0, BORDER)
                        } else {
                            egui::Stroke::NONE
                        })
                        .corner_radius(egui::CornerRadius::same(8));
                        let resp = ui.add(button);
                        if selected {
                            let rect = resp.rect;
                            let underline = egui::Rect::from_min_max(
                                egui::pos2(rect.left() + 8.0, rect.bottom() - 2.0),
                                egui::pos2(rect.right() - 8.0, rect.bottom()),
                            );
                            ui.painter().rect_filled(underline, egui::CornerRadius::same(1), ACCENT);
                        }
                        if resp.clicked() {
                            wanted = Some(tab);
                        }
                    }
                    if let Some(tab) = wanted {
                        self.tab = tab;
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.busy > 0 {
                            ui.spinner();
                            ui.label(egui::RichText::new("Working…").size(12.0).color(MUTED));
                        } else if self.dirty {
                            ui.label(egui::RichText::new("Saving…").size(12.0).color(MUTED));
                        } else if let Some(t) = &self.saved_at {
                            ui.label(egui::RichText::new(format!("Saved {t}")).size(12.0).color(MUTED));
                        }
                    });
                });
            });
    }

    fn status_bar(&mut self, root: &mut egui::Ui) {
        egui::Panel::bottom("status_bar")
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(0x11, 0x13, 0x18))
                    .inner_margin(egui::Margin::symmetric(16, 6)),
            )
            .show(root, |ui| {
                ui.horizontal(|ui| {
                    if let Some((msg, kind)) = &self.status {
                        let (color, icon) = match kind {
                            StatusKind::Ok => (OK, "●"),
                            StatusKind::Error => (ERR, "▲"),
                            StatusKind::Info => (ACCENT, "●"),
                        };
                        ui.label(egui::RichText::new(icon).size(10.0).color(color));
                        ui.add(egui::Label::new(egui::RichText::new(msg).size(12.5).color(TEXT)).truncate());
                    } else {
                        ui.label(egui::RichText::new("Ready.").size(12.5).color(MUTED));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let offline = self
                            .lib
                            .shows
                            .iter()
                            .filter(|s| !s.ignored && s.missing)
                            .count();
                        let available = self
                            .lib
                            .shows
                            .iter()
                            .filter(|s| !s.ignored && !s.missing)
                            .count();
                        let offline_txt = if offline > 0 {
                            format!(" · {offline} offline")
                        } else {
                            String::new()
                        };
                        ui.label(
                            egui::RichText::new(format!(
                                "{} shows · {} files · {}{}",
                                available,
                                self.lib.total_files(),
                                human_size(self.lib.total_size()),
                                offline_txt
                            ))
                            .size(12.0)
                            .color(MUTED),
                        );
                    });
                });
            });
    }

    fn left_panel(&mut self, root: &mut egui::Ui) {
        egui::Panel::left("library_side")
            .resizable(true)
            .default_size(360.0)
            .size_range(300.0..=520.0)
            .frame(egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::same(14)))
            .show(root, |ui| {
                let mut add_clicked = false;
                let mut rescan_clicked = false;
                ui.horizontal(|ui| {
                    section_label(ui, "Library");
                    let available = self
                        .lib
                        .shows
                        .iter()
                        .filter(|s| !s.ignored && !s.missing)
                        .count();
                    let offline = self
                        .lib
                        .shows
                        .iter()
                        .filter(|s| !s.ignored && s.missing)
                        .count();
                    let count_text = if offline > 0 {
                        format!("{available} (+{offline} offline)")
                    } else {
                        available.to_string()
                    };
                    ui.label(egui::RichText::new(count_text).size(11.0).color(MUTED));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new(egui::RichText::new("Rescan").size(12.0).color(TEXT)).fill(CARD).corner_radius(7))
                            .on_hover_text("Scan the library folders again for new or removed files")
                            .clicked()
                        {
                            rescan_clicked = true;
                        }
                        if ui
                            .add(egui::Button::new(egui::RichText::new("+ Add folder").size(12.0).color(DARK_TEXT).strong()).fill(ACCENT).corner_radius(7))
                            .clicked()
                        {
                            add_clicked = true;
                        }
                    });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let clear_w = if self.filter.is_empty() { 0.0 } else { 28.0 };
                    ui.add(
                        egui::TextEdit::singleline(&mut self.filter)
                            .hint_text("Filter shows…")
                            .desired_width((ui.available_width() - clear_w).max(120.0)),
                    );
                    if !self.filter.is_empty()
                        && ui
                            .add(
                                egui::Button::new(egui::RichText::new("×").size(14.0).color(MUTED))
                                    .fill(CARD)
                                    .corner_radius(egui::CornerRadius::same(6)),
                            )
                            .on_hover_text("Clear filter")
                            .clicked()
                    {
                        self.filter.clear();
                    }
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for (opt, label) in [
                        (None, "All"),
                        (Some(MediaKind::Tv), "TV"),
                        (Some(MediaKind::Anime), "Anime"),
                        (Some(MediaKind::Movie), "Movie"),
                    ] {
                        let active = self.kind_filter == opt;
                        let btn = egui::Button::new(
                            egui::RichText::new(label)
                                .size(11.5)
                                .strong()
                                .color(if active { DARK_TEXT } else { MUTED }),
                        )
                        .fill(if active { ACCENT } else { CARD })
                        .stroke(if active {
                            egui::Stroke::NONE
                        } else {
                            egui::Stroke::new(1.0, BORDER)
                        })
                        .corner_radius(egui::CornerRadius::same(6));
                        if ui.add(btn).clicked() {
                            self.kind_filter = opt;
                        }
                    }
                });
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.checkbox(
                        &mut self.only_unmatched,
                        egui::RichText::new("Unmatched").size(12.0).color(MUTED),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        egui::ComboBox::from_id_salt("sidebar_sort")
                            .selected_text(egui::RichText::new(self.sort_order.label()).size(11.5).color(MUTED))
                            .width(122.0)
                            .show_ui(ui, |ui| {
                                for ord in [
                                    SortOrder::Name,
                                    SortOrder::UnmatchedFirst,
                                    SortOrder::MissingFirst,
                                ] {
                                    ui.selectable_value(&mut self.sort_order, ord, ord.label());
                                }
                            });
                    });
                });
                ui.add_space(4.0);

                if self.lib.roots.is_empty() {
                    ui.add_space(12.0);
                    muted(ui, "No library folders yet.");
                    muted(ui, "Add the folder where your anime, TV shows or movies live.");
                }

                let filter = self.filter.to_lowercase();
                struct Row {
                    id: Id,
                    name: String,
                    sub: String,
                    color: egui::Color32,
                    ignored: bool,
                    missing: bool,
                    unmatched: bool,
                    missing_eps: usize,
                    progress: Option<(usize, usize)>,
                    poster_url: Option<String>,
                }
                let mut rows: Vec<Row> = Vec::new();
                for show in &self.lib.shows {
                    if self.only_unmatched && show.matched.is_some() {
                        continue;
                    }
                    if let Some(kf) = self.kind_filter {
                        if show.kind_or_guess() != kf {
                            continue;
                        }
                    }
                    if !filter.is_empty() {
                        let hay = format!(
                            "{} {} {}",
                            show.display_name(),
                            show.guess_title,
                            show.folder_name
                        )
                        .to_lowercase();
                        if !hay.contains(&filter) {
                            continue;
                        }
                    }
                    let progress = if !show.ignored && show.kind_or_guess() != MediaKind::Movie {
                        show.episode_progress()
                    } else {
                        None
                    };
                    let missing_eps = progress
                        .map(|(owned, total)| total.saturating_sub(owned))
                        .unwrap_or(0);
                    let (mut color, mut sub) = if show.ignored {
                        (MUTED, format!("ignored · {} file(s)", show.files.len()))
                    } else if let Some(m) = &show.matched {
                        let kind = show.kind_or_guess();
                        let sub = if kind == MediaKind::Movie {
                            format!("movie · {} · {}", m.provider.short(), show.files.len())
                        } else if let Some((owned, total)) = progress {
                            let rating = m
                                .rating
                                .map(|r| format!("★ {r:.1} · "))
                                .unwrap_or_default();
                            format!("{rating}{owned}/{total} episodes · {}", m.provider.short())
                        } else {
                            let seasons = show.seasons();
                            format!(
                                "{} season(s) · {} files · {}",
                                seasons.len(),
                                show.files.len(),
                                m.provider.short()
                            )
                        };
                        (OK, sub)
                    } else {
                        let kind = show.kind_or_guess();
                        (
                            WARN,
                            format!("not matched · {} · {} files", kind.label().to_lowercase(), show.files.len()),
                        )
                    };
                    if show.missing {
                        color = with_alpha(MUTED, 170);
                        sub = format!("missing · offline · {sub}");
                    }
                    rows.push(Row {
                        id: show.id,
                        name: show.display_name().to_string(),
                        sub,
                        color,
                        ignored: show.ignored,
                        missing: show.missing,
                        unmatched: show.matched.is_none(),
                        missing_eps,
                        progress,
                        poster_url: show.matched.as_ref().and_then(|m| m.poster_url.clone()),
                    });
                }

                match self.sort_order {
                    SortOrder::Name => {
                        rows.sort_by_key(|r| r.name.to_lowercase());
                    }
                    SortOrder::UnmatchedFirst => {
                        rows.sort_by_key(|r| (!r.unmatched, r.missing, r.ignored, r.name.to_lowercase()));
                    }
                    SortOrder::MissingFirst => {
                        rows.sort_by_key(|r| (std::cmp::Reverse(r.missing_eps), r.missing, r.ignored, r.name.to_lowercase()));
                    }
                }

                let mut clicked: Option<Id> = None;
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if rows.is_empty() && !self.lib.shows.is_empty() {
                            ui.add_space(16.0);
                            ui.vertical_centered(|ui| {
                                muted(ui, "No shows match the current filters.");
                            });
                        }
                        for row in &rows {
                            let selected = self.selected == Some(row.id);
                            let fill = if selected { ACCENT_DIM } else { egui::Color32::TRANSPARENT };
                            let frame = egui::Frame::new()
                                .fill(fill)
                                .stroke(if selected {
                                    egui::Stroke::new(1.0, with_alpha(ACCENT, 110))
                                } else {
                                    egui::Stroke::NONE
                                })
                                .corner_radius(egui::CornerRadius::same(8))
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        let _ = self.poster(ui, row.poster_url.as_deref(), &row.name, 48.0, 72.0);
                                        ui.vertical(|ui| {
                                            let name_color = if row.missing {
                                                with_alpha(MUTED, 170)
                                            } else if row.ignored {
                                                MUTED
                                            } else {
                                                TEXT
                                            };
                                            let sub_color = if row.missing {
                                                with_alpha(MUTED, 140)
                                            } else {
                                                MUTED
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&row.name).size(14.0).strong().color(name_color),
                                                )
                                                .truncate(),
                                            );
                                            ui.horizontal(|ui| {
                                                ui.label(egui::RichText::new("●").size(9.0).color(row.color));
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&row.sub).size(11.5).color(sub_color),
                                                    )
                                                    .truncate(),
                                                );
                                            });
                                            if let Some((owned, total)) = row.progress {
                                                if total > 0 && !row.missing {
                                                    ui.add_space(4.0);
                                                    let bar_color = if owned >= total { OK } else { ACCENT };
                                                    progress_bar(ui, owned as f32 / total as f32, 4.0, bar_color);
                                                }
                                            }
                                        });
                                    });
                                });
                            if selected {
                                let rect = frame.response.rect;
                                let bar = egui::Rect::from_min_max(
                                    egui::pos2(rect.left() + 1.0, rect.top() + 8.0),
                                    egui::pos2(rect.left() + 4.0, rect.bottom() - 8.0),
                                );
                                ui.painter().rect_filled(bar, egui::CornerRadius::same(2), ACCENT);
                            }
                            let resp = frame
                                .response
                                .interact(egui::Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            let resp = if row.missing {
                                resp.on_hover_text(
                                    "Folder not found (drive offline or show removed from disk). Its match and edits are kept until you delete it from the library.",
                                )
                            } else {
                                resp
                            };
                            if resp.clicked() {
                                clicked = Some(row.id);
                            }
                            ui.add_space(2.0);
                        }
                    });
                if let Some(id) = clicked {
                    self.select_show(Some(id));
                    self.tab = Tab::Library;
                }
                if add_clicked {
                    self.open_browser(BrowserTarget::AddRoot);
                }
                if rescan_clicked {
                    self.start_scan(ui.ctx());
                }
            });
    }

    fn show_browser(&mut self, ctx: &egui::Context) {
        let Some(b) = &mut self.browser else { return };
        let mut open = true;
        let mut chosen: Option<PathBuf> = None;
        let mut cancelled = false;
        let title = match b.target {
            BrowserTarget::AddRoot => "Add library folder",
            BrowserTarget::ExportDir => "Choose export folder",
        };
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(560.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut b.path_input)
                            .desired_width(440.0)
                            .font(egui::TextStyle::Monospace),
                    );
                    let entered = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.button("Go").clicked() || entered {
                        b.go_to(PathBuf::from(b.path_input.trim()));
                    }
                });
                if let Some(err) = &b.error {
                    ui.label(egui::RichText::new(err).color(ERR).size(12.5));
                }
                ui.add_space(4.0);
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(0x14, 0x16, 0x1c))
                    .stroke(egui::Stroke::new(1.0, BORDER))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(320.0).auto_shrink([false, false]).show(ui, |ui| {
                            let mut nav: Option<PathBuf> = None;
                            if let Some(parent) = b.current.parent() {
                                if ui
                                    .add(
                                        egui::Button::new(egui::RichText::new("↑  ..").monospace().color(MUTED))
                                            .fill(egui::Color32::TRANSPARENT),
                                    )
                                    .clicked()
                                {
                                    nav = Some(parent.to_path_buf());
                                }
                            }
                            for dir in &b.entries {
                                let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                                if ui
                                    .add(
                                        egui::Button::new(egui::RichText::new(format!("›  {name}")).color(TEXT))
                                            .fill(egui::Color32::TRANSPARENT),
                                    )
                                    .clicked()
                                {
                                    nav = Some(dir.clone());
                                }
                            }
                            if let Some(p) = nav {
                                b.go_to(p);
                            }
                        });
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if primary_button(ui, "Select this folder").clicked() {
                        chosen = Some(b.current.clone());
                    }
                    if ghost_button(ui, "Cancel").clicked() {
                        cancelled = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        muted(ui, &b.current.display().to_string());
                    });
                });
            });

        if let Some(path) = chosen {
            let target = self.browser.as_ref().map(|b| b.target);
            self.browser = None;
            match target {
                Some(BrowserTarget::AddRoot) => self.add_root(ctx, path),
                Some(BrowserTarget::ExportDir) => {
                    let mut p = path.join("collection-report.txt");
                    if p.exists() {
                        p = path.join(format!(
                            "collection-report-{}.txt",
                            chrono::Local::now().format("%Y%m%d-%H%M%S")
                        ));
                    }
                    self.export_path = p.display().to_string();
                    self.set_info(format!("Export folder set: {}", path.display()));
                }
                None => {}
            }
            return;
        }
        if cancelled || !open {
            self.browser = None;
        }
    }

    fn show_modals(&mut self, ctx: &egui::Context) {
        self.show_apply_confirm(ctx);
        self.show_cleanup_confirm(ctx);
        self.show_language_picker(ctx);
        self.show_forget_confirm(ctx);
        self.show_remove_show_confirm(ctx);
    }

    pub fn delete_show_from_library(&mut self, id: Id) {
        let name = self
            .lib
            .show(id)
            .map(|s| s.display_name().to_string())
            .unwrap_or_default();
        self.lib.shows.retain(|s| s.id != id);
        if self.selected == Some(id) {
            let next = self.lib.shows.first().map(|s| s.id);
            self.selected = None;
            self.search = SearchState::default();
            if let Some(next_id) = next {
                self.select_show(Some(next_id));
            }
        }
        self.plan = Plan::default();
        self.plan_built = false;
        self.plan_dirty = true;
        self.cleanup = audio::CleanupPlan::default();
        self.cleanup_built = false;
        self.cleanup_dirty = true;
        self.dirty = true;
        self.report_dirty = true;
        self.set_info(format!(
            "Deleted \"{name}\" from the library. Files on disk were not touched."
        ));
    }

    fn show_remove_show_confirm(&mut self, ctx: &egui::Context) {
        let Some(id) = self.show_remove_confirm else {
            return;
        };
        let name = self
            .lib
            .show(id)
            .map(|s| s.display_name().to_string())
            .unwrap_or_else(|| "this show".into());
        let mut confirm = false;
        let mut cancel = false;
        let resp = egui::Modal::new(egui::Id::unique("remove_show_confirm")).show(ctx, |ui| {
            ui.set_width(470.0);
            ui.label(
                egui::RichText::new(format!("Delete \"{name}\" from the library?"))
                    .size(19.0)
                    .strong()
                    .color(TEXT),
            );
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(
                    "This forgets the show, its metadata match, numbering edits and remembered file list inside Kurator. Your files on disk are NOT deleted or changed.",
                )
                .size(13.5)
                .color(TEXT),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if danger_button(ui, "Delete from library").clicked() {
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
            self.show_remove_confirm = None;
            self.delete_show_from_library(id);
        } else if cancel {
            self.show_remove_confirm = None;
        }
    }
}

impl eframe::App for KuratorApp {
    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = root.ctx().clone();
        self.poll_tasks(&ctx);
        self.ensure_posters(&ctx);
        if self.busy > 0 {
            ctx.request_repaint_after(Duration::from_millis(80));
        }

        self.top_bar(root);
        self.status_bar(root);
        self.left_panel(root);

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::same(18)))
            .show(root, |ui| match self.tab {
                Tab::Library => self.ui_library(ui),
                Tab::Rename => self.ui_rename(ui),
                Tab::Cleanup => self.ui_cleanup(ui),
                Tab::Collection => self.ui_collection(ui),
                Tab::Settings => self.ui_settings(ui),
            });

        self.show_browser(&ctx);
        self.show_modals(&ctx);

        if self.dirty {
            self.report_dirty = true;
            match persist::save_library(&self.lib) {
                Ok(()) => {
                    self.dirty = false;
                    self.saved_at = Some(chrono::Local::now().format("%H:%M:%S").to_string());
                }
                Err(e) => {
                    self.dirty = false;
                    self.status = Some((format!("Could not save library: {e}"), StatusKind::Error));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/// Map absolute (anime) episode numbers onto the matched episode list.
pub fn auto_map_absolute(show: &mut ShowItem, force: bool) {
    let Some(m) = &show.matched else { return };
    let table = m.absolute_table();
    if table.is_empty() {
        return;
    }
    let seasons = m.seasons();
    for f in &mut show.files {
        if f.manual && !force {
            continue;
        }
        if f.parsed.absolute {
            if f.season.is_none() || force {
                if let Some(n) = f.parsed.episode {
                    if n >= 1 && (n as usize) <= table.len() {
                        let ep = &table[(n - 1) as usize];
                        f.season = Some(ep.season);
                        f.episode = Some(ep.number);
                        if force {
                            f.manual = false;
                        }
                    }
                }
            }
        } else if f.season.is_none() && seasons.len() == 1 && f.episode.is_some() {
            f.season = Some(seasons[0]);
        }
    }
}

/// Redo numbering from scratch using the original parsed numbers.
pub fn reset_numbering(show: &mut ShowItem) {
    for f in &mut show.files {
        f.manual = false;
        f.title_override = None;
        f.season = crate::parse::effective_season(&f.parsed, f.season_hint);
        f.episode = f.parsed.episode;
    }
    auto_map_absolute(show, false);
}

/// Renumber each season 1..n in current episode order.
pub fn renumber_sequential(show: &mut ShowItem) {
    use std::collections::BTreeMap;
    let mut groups: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (i, f) in show.files.iter().enumerate() {
        let (s, _) = show.effective(f);
        groups.entry(s.unwrap_or(1)).or_default().push(i);
    }
    for (s, mut idxs) in groups {
        idxs.sort_by_key(|&i| {
            let f = &show.files[i];
            (
                f.episode.or(f.parsed.episode).unwrap_or(u32::MAX),
                f.path.clone(),
            )
        });
        for (n, i) in idxs.into_iter().enumerate() {
            let f = &mut show.files[i];
            f.season = Some(s);
            f.episode = Some(n as u32 + 1);
            f.manual = true;
        }
    }
}

/// Default (favourite) metadata source for a kind of media.
pub fn default_provider_for(kind: MediaKind, settings: &Settings) -> Provider {
    match kind {
        MediaKind::Anime => settings.favorite_anime_source,
        MediaKind::Movie => settings.favorite_movie_source,
        _ => settings.favorite_tv_source,
    }
}

/// Open a URL in the user's default browser.
pub fn open_url(url: &str) {
    let url = url.trim();
    if url.is_empty() {
        return;
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("cmd").args(["/C", "start", ""]).arg(url).spawn();
    }
}

pub fn open_in_file_manager(path: &Path) {
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
}

/// Register a system font that covers CJK titles and symbols such as arrows and dots.
/// Purely optional: if none of the files exist the app keeps egui's built-in fonts.
fn install_unicode_fallback(ctx: &egui::Context) {
    const CANDIDATES: &[&str] = &[
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\meiryo.ttc",
    ];
    for path in CANDIDATES {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "unicode_fallback".to_owned(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(family).or_default().push("unicode_fallback".to_owned());
            }
            ctx.set_fonts(fonts);
            return;
        }
    }
}

fn configure_style(ctx: &egui::Context) {
    install_unicode_fallback(ctx);
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = egui::Color32::from_rgb(0x0f, 0x11, 0x17);
    visuals.faint_bg_color = egui::Color32::from_rgb(0x1c, 0x20, 0x2a);
    visuals.code_bg_color = egui::Color32::from_rgb(0x17, 0x1a, 0x22);
    visuals.override_text_color = Some(TEXT);
    visuals.widgets.noninteractive.bg_fill = CARD;
    visuals.widgets.noninteractive.weak_bg_fill = CARD;
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, BORDER);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, TEXT);
    visuals.widgets.inactive.bg_fill = CARD;
    visuals.widgets.inactive.weak_bg_fill = CARD;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, TEXT);
    visuals.widgets.hovered.bg_fill = CARD_HI;
    visuals.widgets.hovered.weak_bg_fill = CARD_HI;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, ACCENT);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0, TEXT);
    visuals.widgets.active.bg_fill = ACCENT_DIM;
    visuals.widgets.active.weak_bg_fill = ACCENT_DIM;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0, ACCENT);
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0, TEXT);
    visuals.widgets.open.bg_fill = CARD_HI;
    visuals.widgets.open.weak_bg_fill = CARD_HI;
    visuals.selection.bg_fill = ACCENT_DIM;
    visuals.selection.stroke = egui::Stroke::new(1.5, ACCENT);
    visuals.hyperlink_color = ACCENT;
    visuals.window_stroke = egui::Stroke::new(1.0, BORDER);
    visuals.window_corner_radius = egui::CornerRadius::same(10);
    visuals.menu_corner_radius = egui::CornerRadius::same(8);

    ctx.set_theme(egui::Theme::Dark);
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.interact_size.y = 26.0;
    style.spacing.scroll.bar_width = 8.0;
    use egui::{FontFamily::Proportional, FontId, TextStyle};
    style.text_styles.insert(TextStyle::Body, FontId::new(14.0, Proportional));
    style.text_styles.insert(TextStyle::Button, FontId::new(13.5, Proportional));
    style.text_styles.insert(TextStyle::Small, FontId::new(11.5, Proportional));
    style.text_styles.insert(TextStyle::Heading, FontId::new(22.0, Proportional));
    style.text_styles.insert(TextStyle::Monospace, FontId::new(12.5, egui::FontFamily::Monospace));
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
}
