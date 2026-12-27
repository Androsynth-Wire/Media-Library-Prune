//! On-disk persistence: library state, metadata cache and report export.

use crate::model::*;
use std::path::{Path, PathBuf};

pub fn config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("KURATOR_CONFIG_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .ok()
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var("HOME").ok().map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("kurator")
}

pub fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .map(PathBuf::from)
        .ok()
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub fn library_path() -> PathBuf {
    config_dir().join("library.json")
}

pub fn cache_dir() -> PathBuf {
    config_dir().join("cache")
}

pub fn reports_dir() -> PathBuf {
    config_dir().join("reports")
}

pub fn poster_dir() -> PathBuf {
    config_dir().join("posters")
}

fn url_hash(url: &str) -> u64 {
    // FNV-1a 64-bit: stable across runs, no external crate needed.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in url.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn poster_cache_path(url: &str) -> PathBuf {
    poster_dir().join(format!("{:016x}.img", url_hash(url)))
}

pub fn load_cached_poster(url: &str) -> Option<Vec<u8>> {
    let bytes = std::fs::read(poster_cache_path(url)).ok()?;
    if bytes.is_empty() { None } else { Some(bytes) }
}

pub fn store_cached_poster(url: &str, bytes: &[u8]) {
    let dir = poster_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let _ = std::fs::write(poster_cache_path(url), bytes);
}

pub fn load_library() -> Library {
    let path = library_path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Library::default();
    };
    match serde_json::from_str::<Library>(&text) {
        Ok(mut lib) => {
            // Old saves might contain duplicate ids; repair next_id just in case.
            let max_id = lib
                .shows
                .iter()
                .flat_map(|s| std::iter::once(s.id).chain(s.files.iter().map(|f| f.id)))
                .max()
                .unwrap_or(0);
            if lib.next_id <= max_id {
                lib.next_id = max_id + 1;
            }
            // The first cut of audio cleanup defaulted to keeping Japanese; the
            // intended default is English. Migrate that untouched old default
            // (cleanup disabled, keep list left at `jpn`), but preserve an
            // explicitly enabled `jpn` keep list.
            let legacy_cleanup_off = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| {
                    v.pointer("/settings/remove_other_audio")
                        .and_then(|b| b.as_bool())
                })
                == Some(false);
            if legacy_cleanup_off
                && lib.settings.audio_keep_languages.trim().eq_ignore_ascii_case("jpn")
            {
                lib.settings.audio_keep_languages = "eng".into();
            }
            lib
        }
        Err(e) => {
            // Keep a copy of the unreadable file so the user does not lose it.
            let backup = path.with_extension(format!("corrupt-{}.json", chrono::Local::now().format("%Y%m%d%H%M%S")));
            let _ = std::fs::copy(&path, &backup);
            eprintln!("Kurator: could not parse library.json ({e}); backed up to {}", backup.display());
            Library::default()
        }
    }
}

pub fn save_library(lib: &Library) -> Result<(), String> {
    let dir = config_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("create config dir: {e}"))?;
    let path = library_path();
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(lib).map_err(|e| format!("serialize: {e}"))?;
    std::fs::write(&tmp, text).map_err(|e| format!("write: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("replace: {e}"))?;
    Ok(())
}

fn cache_path(provider: Provider, remote_id: u64) -> PathBuf {
    cache_dir().join(format!("{}_{}.json", provider.slug(), remote_id))
}

pub fn load_cached_match(provider: Provider, remote_id: u64) -> Option<MatchInfo> {
    let text = std::fs::read_to_string(cache_path(provider, remote_id)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn store_cached_match(m: &MatchInfo) {
    let dir = cache_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if let Ok(text) = serde_json::to_string(m) {
        let _ = std::fs::write(cache_path(m.provider, m.remote_id), text);
    }
}

// ---------------------------------------------------------------------------
// Collection report
// ---------------------------------------------------------------------------

pub fn build_report(lib: &Library) -> String {
    let mut out = String::new();
    out.push_str("KURATOR COLLECTION REPORT\n");
    out.push_str("=========================\n");
    out.push_str(&format!("Generated : {}\n", chrono::Local::now().format("%Y-%m-%d %H:%M")));
    out.push_str(&format!("Library   : {}\n", lib.roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", ")));
    let offline = lib
        .shows
        .iter()
        .filter(|s| !s.ignored && s.missing)
        .count();
    out.push_str(&format!(
        "Shows     : {} ({} matched) · {} files · {}\n",
        lib.shows.iter().filter(|s| !s.ignored && !s.missing).count(),
        lib.matched_count(),
        lib.total_files(),
        human_size(lib.total_size())
    ));
    if offline > 0 {
        out.push_str(&format!(
            "Offline   : {} show(s) missing from disk (matches kept in the library)\n",
            offline
        ));
    }
    out.push('\n');

    let mut shows: Vec<&ShowItem> = lib
        .shows
        .iter()
        .filter(|s| !s.ignored && !s.missing)
        .collect();
    shows.sort_by(|a, b| a.display_name().to_lowercase().cmp(&b.display_name().to_lowercase()));

    for show in shows {
        let kind = show.kind_or_guess();
        let year_txt = show.year().map(|y| format!(" ({y})")).unwrap_or_default();
        match &show.matched {
            Some(m) => out.push_str(&format!(
                "== {}{} [{} #{} · {}] ==\n",
                m.name,
                year_txt,
                m.provider.label(),
                m.remote_id,
                kind.label()
            )),
            None => out.push_str(&format!(
                "== {}{} [not matched · {}] ==\n",
                show.display_name(),
                year_txt,
                kind.label()
            )),
        }
        out.push_str(&format!("Folder    : {}\n", show.dir.display()));
        out.push_str(&format!("On disk   : {} files · {}\n", show.files.len(), human_size(show.total_size())));

        if let Some(m) = &show.matched {
            if kind == MediaKind::Movie || m.episodes.is_empty() {
                out.push_str("Status    : movie\n");
            } else {
                let meta_seasons = m.seasons();
                let mut total_have = 0usize;
                for s in &meta_seasons {
                    let total = m.episodes.iter().filter(|e| e.season == *s).count();
                    let have = show
                        .files
                        .iter()
                        .filter(|f| {
                            let (fs, fe) = show.effective(f);
                            fs == Some(*s) && fe.map(|e| m.has_episode(*s, e)).unwrap_or(false)
                        })
                        .count();
                    total_have += have;
                    let missing: Vec<String> = show
                        .missing_episodes()
                        .into_iter()
                        .filter(|e| e.season == *s)
                        .map(|e| format!("{:02}", e.number))
                        .collect();
                    let season_label = if *s == 0 { "Specials".to_string() } else { format!("Season {s}") };
                    out.push_str(&format!(
                        "  {season_label:<10}: {have}/{total} episodes{}",
                        if missing.is_empty() { " · complete".to_string() } else { format!(" · missing E{}", missing.join(", E")) }
                    ));
                    out.push('\n');
                }
                let extra = show
                    .files
                    .iter()
                    .filter(|f| {
                        let (fs, fe) = show.effective(f);
                        match (fs, fe) {
                            (Some(s), Some(e)) => !m.has_episode(s, e),
                            _ => true,
                        }
                    })
                    .count();
                out.push_str(&format!(
                    "Matched   : {}/{} episodes in metadata{}\n",
                    total_have,
                    m.episodes.len(),
                    if extra > 0 { format!(" · {extra} local file(s) not found in metadata") } else { String::new() }
                ));
            }
            let mut details: Vec<String> = Vec::new();
            if let (Some(rating), Some(source)) = (m.rating, m.rating_source.as_deref()) {
                details.push(match m.rating_votes {
                    Some(v) if v > 0 => format!("{rating:.1}/10 {source} ({v} votes)"),
                    _ => format!("{rating:.1}/10 {source}"),
                });
            }
            if let Some(status) = &m.status {
                details.push(status.clone());
            }
            if let Some(runtime) = m.runtime {
                details.push(format!("{runtime} min"));
            }
            if let Some(season) = &m.season_label {
                details.push(season.clone());
            }
            if let Some(source) = &m.source {
                details.push(format!("source: {source}"));
            }
            if !details.is_empty() {
                out.push_str(&format!("Details   : {}\n", details.join(" · ")));
            }
            if !m.genres.is_empty() {
                out.push_str(&format!("Genres    : {}\n", m.genres.join(", ")));
            }
            if !m.studios.is_empty() {
                out.push_str(&format!("Studios   : {}\n", m.studios.join(", ")));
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
                out.push_str(&format!("IDs       : {}\n", ids.join(" · ")));
            }
            if let Some(url) = m.mal_url.as_ref().or(m.page_url.as_ref()) {
                out.push_str(&format!("Link      : {url}\n"));
            }
            if !m.overview.is_empty() {
                let short: String = m.overview.chars().take(240).collect();
                out.push_str(&format!("Overview  : {}{}\n", short, if m.overview.chars().count() > 240 { "…" } else { "" }));
            }
        } else if !show.notes.is_empty() {
            out.push_str(&format!("Note      : {}\n", show.notes));
        }

        out.push_str("Files:\n");
        let mut files: Vec<&EpisodeFile> = show.files.iter().collect();
        files.sort_by_key(|f| {
            let (s, e) = show.effective(f);
            (s.unwrap_or(u32::MAX), e.unwrap_or(u32::MAX), f.path.clone())
        });
        for f in files {
            let (s, e) = show.effective(f);
            let tag = match (s, e) {
                (Some(s), Some(e)) => format!("S{s:02}E{e:02}"),
                (None, Some(e)) if kind == MediaKind::Movie => format!("  #{e:<3}"),
                _ => "  --  ".to_string(),
            };
            let title = f
                .display_title(show.matched.as_ref())
                .map(|t| t.to_string())
                .or_else(|| f.parsed.episode_title_hint.clone())
                .unwrap_or_default();
            let file_name = f.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            out.push_str(&format!(
                "  {tag}  {:<38}  {:>9}  {}\n",
                truncate(&title, 38),
                human_size(f.size),
                file_name
            ));
        }
        out.push('\n');
    }

    let unmatched: Vec<&ShowItem> = lib
        .shows
        .iter()
        .filter(|s| s.matched.is_none() && !s.ignored && !s.missing)
        .collect();
    if !unmatched.is_empty() {
        out.push_str("UNMATCHED FOLDERS\n-----------------\n");
        for s in unmatched {
            out.push_str(&format!("  {} — {}\n", s.display_name(), s.dir.display()));
        }
    }
    out
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

pub fn export_report(lib: &Library, path: &Path) -> Result<PathBuf, String> {
    let text = build_report(lib);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Could not create {}: {e}", parent.display()))?;
        }
    }
    std::fs::write(path, text).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
    Ok(path.to_path_buf())
}
