//! Rename planning, applying and undoing.
//!
//! Nothing here touches the filesystem until `apply_plan` is called explicitly
//! after the user has reviewed the preview.

use crate::model::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpKind {
    Video,
    Companion,
}

#[derive(Clone, Debug)]
pub struct RenameOp {
    #[allow(dead_code)]
    pub id: u64,
    pub show_id: Id,
    pub show_name: String,
    pub kind: OpKind,
    pub from: PathBuf,
    pub to: PathBuf,
    pub selected: bool,
    /// Some(reason) when this op cannot be applied.
    pub conflict: Option<String>,
    pub note: String,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub ops: Vec<RenameOp>,
    /// Things that could not be planned, e.g. "Show: S01E05 has no episode number".
    pub skipped: Vec<String>,
}

impl Plan {
    pub fn selectable_count(&self) -> usize {
        self.ops.iter().filter(|o| o.selected && o.conflict.is_none()).count()
    }

    pub fn selected_ops(&self) -> Vec<RenameOp> {
        self.ops
            .iter()
            .filter(|o| o.selected && o.conflict.is_none())
            .cloned()
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Templates
// ---------------------------------------------------------------------------

fn vars_for(show: &ShowItem) -> HashMap<&'static str, String> {
    let mut vars: HashMap<&'static str, String> = HashMap::new();
    vars.insert("show", show.display_name().to_string());
    vars.insert("year", show.year().map(|y| y.to_string()).unwrap_or_default());
    let m = show.matched.as_ref();
    vars.insert("tvdbid", m.and_then(|m| m.tvdb_id).map(|n| n.to_string()).unwrap_or_default());
    vars.insert("tmdbid", m.and_then(|m| m.tmdb_id).map(|n| n.to_string()).unwrap_or_default());
    vars.insert("imdbid", m.and_then(|m| m.imdb_id.clone()).unwrap_or_default());
    vars
}

pub fn expand_template(tpl: &str, vars: &HashMap<&'static str, String>) -> String {
    let mut out = String::new();
    let mut chars = tpl.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '{' {
            let mut name = String::new();
            let mut closed = false;
            while let Some(nc) = chars.next() {
                if nc == '}' {
                    closed = true;
                    break;
                }
                name.push(nc);
            }
            if closed {
                let (key, pad) = match name.split_once(':') {
                    Some((k, p)) => {
                        let width = p.strip_prefix('0').and_then(|s| s.parse::<usize>().ok());
                        (k, width)
                    }
                    None => (name.as_str(), None),
                };
                let val = vars.get(key).cloned().unwrap_or_default();
                match pad {
                    Some(w) => out.push_str(&format!("{:0>width$}", val, width = w)),
                    None => out.push_str(&val),
                }
                continue;
            }
            out.push('{');
            out.push_str(&name);
        } else {
            out.push(c);
        }
    }
    out
}

/// Remove empty placeholders and tidy separators left after substitution.
fn cleanup_rendered(s: &str) -> String {
    let mut t = s.to_string();
    loop {
        let before = t.clone();
        t = t.replace("()", "").replace("[]", "").replace("( )", "").replace("[ ]", "");
        t = t.replace("  ", " ");
        if t == before {
            break;
        }
    }
    loop {
        let before = t.clone();
        let trimmed = t.trim();
        let trimmed = trimmed
            .trim_end_matches(|c: char| c == '-' || c == '|' || c == '~' || c == '.' || c == '_' || c == ' ' || c == ',' || c == ';')
            .trim_start_matches(|c: char| c == '-' || c == '|' || c == '~' || c == ' ' || c == ',' || c == ';');
        t = trimmed.to_string();
        if t == before {
            break;
        }
    }
    t
}

/// Make a single path component safe on Linux, Windows and macOS.
pub fn sanitize_component(s: &str) -> String {
    let cleaned = cleanup_rendered(s);
    let mut out = String::with_capacity(cleaned.len());
    let mut last_space = false;
    for c in cleaned.chars() {
        let c = match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => ' ',
            c if c.is_control() => ' ',
            c => c,
        };
        if c == ' ' {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    let mut out = out.trim().trim_end_matches(['.', ' ']).to_string();
    if out.chars().count() > 170 {
        out = out.chars().take(170).collect::<String>().trim().trim_end_matches(['.', ' ']).to_string();
    }
    if out.is_empty() {
        out = "Untitled".to_string();
    }
    out
}

pub fn show_folder_name(show: &ShowItem, settings: &Settings) -> String {
    let kind = show.kind_or_guess();
    let tpl = if kind == MediaKind::Movie {
        &settings.movie_folder_template
    } else {
        &settings.show_folder_template
    };
    let vars = vars_for(show);
    let mut name = sanitize_component(&expand_template(tpl, &vars));
    let m = show.matched.as_ref();
    if kind == MediaKind::Movie {
        if settings.append_tmdb_id {
            if let Some(id) = m.and_then(|m| m.tmdb_id) {
                name.push_str(&format!(" [tmdbid-{id}]"));
            }
        }
    } else if settings.append_tvdb_id {
        if let Some(id) = m.and_then(|m| m.tvdb_id) {
            name.push_str(&format!(" [tvdbid-{id}]"));
        }
    }
    name
}

pub fn season_folder_name(season: u32, settings: &Settings) -> String {
    let mut vars: HashMap<&'static str, String> = HashMap::new();
    vars.insert("season", season.to_string());
    sanitize_component(&expand_template(&settings.season_folder_template, &vars))
}

fn episode_file_name(show: &ShowItem, f: &EpisodeFile, season: u32, episode: u32, title: &str, settings: &Settings) -> String {
    let kind = show.kind_or_guess();
    let tpl = match kind {
        MediaKind::Anime => &settings.anime_file_template,
        MediaKind::Movie => &settings.movie_file_template,
        _ => &settings.tv_file_template,
    };
    let mut vars = vars_for(show);
    vars.insert("season", season.to_string());
    vars.insert("episode", episode.to_string());
    vars.insert("title", title.to_string());
    vars.insert("abs", f.parsed.episode.unwrap_or(episode).to_string());
    sanitize_component(&expand_template(tpl, &vars))
}

/// New folder the show's files should live in (keeping its parent directory).
fn target_show_dir(show: &ShowItem, settings: &Settings) -> PathBuf {
    let folder = show_folder_name(show, settings);
    if show.container || show.dir == show.root {
        show.dir.join(folder)
    } else {
        show.dir
            .parent()
            .unwrap_or(&show.root)
            .join(folder)
    }
}

fn companion_target(new_dir: &Path, new_video_stem: &str, old_video_stem: &str, companion: &Path) -> Option<PathBuf> {
    let cstem = companion.file_stem()?.to_string_lossy().to_string();
    let cext = companion.extension()?.to_string_lossy().to_lowercase();
    let suffix = cstem.strip_prefix(old_video_stem).unwrap_or("");
    let suffix = if suffix.is_empty() || suffix.starts_with(['.', '_', ' ', '-']) {
        suffix.to_string()
    } else {
        format!(".{suffix}")
    };
    Some(new_dir.join(format!("{new_video_stem}{suffix}.{cext}")))
}

// ---------------------------------------------------------------------------
// Planning
// ---------------------------------------------------------------------------

pub fn build_plan(lib: &Library, show_ids: &[Id]) -> Plan {
    let settings = &lib.settings;
    let mut plan = Plan::default();
    let mut next_op_id = 1u64;

    for show in lib
        .shows
        .iter()
        .filter(|s| show_ids.contains(&s.id) && !s.ignored && !s.missing)
    {
        let kind = show.kind_or_guess();
        let is_movie = kind == MediaKind::Movie;
        let new_dir = target_show_dir(show, settings);
        if new_dir.components().count() == 0 {
            plan.skipped.push(format!("{}: template produced an empty folder name.", show.display_name()));
            continue;
        }
        if is_movie && show.files.len() > 1 {
            // Multiple files in a "movie" item: rename each as its own movie file in the folder.
        }

        let mut show_season_dirs: HashMap<u32, PathBuf> = HashMap::new();

        for f in &show.files {
            if !f.include {
                continue;
            }
            let old_video_stem = f.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let ext = f.ext.to_lowercase();

            let (to, note) = if is_movie {
                let title = f
                    .title_override
                    .clone()
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_default();
                let mut vars = vars_for(show);
                // A per-file title override renames the movie itself.
                if !title.is_empty() {
                    vars.insert("show", title.clone());
                }
                let name = sanitize_component(&expand_template(&settings.movie_file_template, &vars));
                let target = new_dir.join(format!("{name}.{ext}"));
                (target, "Movie".to_string())
            } else {
                let (season_opt, ep_opt) = show.effective(f);
                let Some(episode) = ep_opt else {
                    plan.skipped.push(format!(
                        "{}: {} has no episode number - set it manually.",
                        show.display_name(),
                        f.rel
                    ));
                    continue;
                };
                let season = season_opt.unwrap_or(1);
                let title = f
                    .display_title(show.matched.as_ref())
                    .map(|s| s.to_string())
                    .or_else(|| f.parsed.episode_title_hint.clone())
                    .unwrap_or_default();
                let file_name = episode_file_name(show, f, season, episode, &title, settings);
                let season_dir = show_season_dirs
                    .entry(season)
                    .or_insert_with(|| new_dir.join(season_folder_name(season, settings)))
                    .clone();
                let mut note = String::new();
                if title.is_empty() {
                    note = "No episode title (number only)".into();
                } else if f.title_override.is_some() {
                    note = "Custom title".into();
                } else if let Some(m) = &show.matched {
                    if !m.has_episode(season, episode) && kind != MediaKind::Unknown {
                        note = format!("S{season:02}E{episode:02} is not in the matched episode list");
                    }
                }
                (season_dir.join(format!("{file_name}.{ext}")), note)
            };

            if to != f.path {
                plan.ops.push(RenameOp {
                    id: next_op_id,
                    show_id: show.id,
                    show_name: show.display_name().to_string(),
                    kind: OpKind::Video,
                    from: f.path.clone(),
                    to: to.clone(),
                    selected: true,
                    conflict: None,
                    note,
                });
                next_op_id += 1;
            }

            if settings.include_companions {
                let new_stem = to.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                let new_dir = to.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                for comp in &f.companions {
                    if let Some(cto) = companion_target(&new_dir, &new_stem, &old_video_stem, comp) {
                        if cto != *comp {
                            plan.ops.push(RenameOp {
                                id: next_op_id,
                                show_id: show.id,
                                show_name: show.display_name().to_string(),
                                kind: OpKind::Companion,
                                from: comp.clone(),
                                to: cto,
                                selected: true,
                                conflict: None,
                                note: "Subtitle / companion file".into(),
                            });
                            next_op_id += 1;
                        }
                    }
                }
            }
        }

    }

    detect_conflicts(&mut plan);
    plan
}

/// True when a preview for this show would contain at least one rename (or a file
/// that needs manual fixing before it can be renamed).
pub fn show_needs_cleanup(lib: &Library, show_id: Id) -> bool {
    if lib.show(show_id).map(|s| s.missing || s.ignored).unwrap_or(true) {
        return false;
    }
    let plan = build_plan(lib, &[show_id]);
    !plan.skipped.is_empty() || plan.ops.iter().any(|o| o.selected && o.conflict.is_none())
}

fn detect_conflicts(plan: &mut Plan) {
    // Duplicate targets inside the plan.
    let mut target_counts: HashMap<PathBuf, usize> = HashMap::new();
    for op in &plan.ops {
        *target_counts.entry(op.to.clone()).or_default() += 1;
    }
    let sources: HashSet<PathBuf> = plan.ops.iter().map(|o| o.from.clone()).collect();
    for op in &mut plan.ops {
        if op.conflict.is_some() {
            continue;
        }
        if target_counts.get(&op.to).copied().unwrap_or(0) > 1 {
            op.conflict = Some("Another file in this plan has the same target name".into());
            op.selected = false;
            continue;
        }
        if op.to.exists() && op.to != op.from {
            // If the existing target is itself being renamed away in this plan, it is fine.
            if !sources.contains(&op.to) {
                op.conflict = Some("A file with the target name already exists".into());
                op.selected = false;
                continue;
            }
        }
        if op.to == op.from {
            op.selected = false;
        }
    }
}

// ---------------------------------------------------------------------------
// Apply
// ---------------------------------------------------------------------------

fn create_dirs_tracked(path: &Path, created: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    let mut missing = Vec::new();
    let mut cur = path.to_path_buf();
    while !cur.exists() {
        missing.push(cur.clone());
        match cur.parent() {
            Some(p) if p != cur => cur = p.to_path_buf(),
            _ => break,
        }
    }
    std::fs::create_dir_all(path)?;
    missing.reverse();
    created.extend(missing);
    Ok(())
}

fn prune_empty_dirs(start: &Path, stop_at: &Path, root: &Path, removed: &mut Vec<PathBuf>) {
    let mut cur = start.to_path_buf();
    loop {
        if cur == root || !cur.starts_with(root) {
            break;
        }
        if std::fs::remove_dir(&cur).is_ok() {
            removed.push(cur.clone());
        } else {
            // Not empty (or missing): nothing above it can become empty either.
            break;
        }
        if cur == stop_at {
            break;
        }
        match cur.parent() {
            Some(p) if p != cur => cur = p.to_path_buf(),
            _ => break,
        }
    }
}

/// Apply the selected, conflict-free ops. Rolls back on the first error.
pub fn apply_plan(lib: &mut Library, ops: &[RenameOp]) -> Result<UndoBatch, String> {
    let chosen: Vec<&RenameOp> = ops
        .iter()
        .filter(|o| o.selected && o.conflict.is_none() && o.from != o.to)
        .collect();
    if chosen.is_empty() {
        return Err("No renames selected.".into());
    }
    // Validate again right before touching the disk.
    for op in &chosen {
        if !op.from.exists() {
            return Err(format!("Source no longer exists: {}", op.from.display()));
        }
        if op.to.exists() && op.to != op.from {
            return Err(format!("Target already exists: {}", op.to.display()));
        }
    }

    let mut created_dirs: Vec<PathBuf> = Vec::new();
    let mut done: Vec<UndoOp> = Vec::new();

    for op in &chosen {
        if let Some(parent) = op.to.parent() {
            if let Err(e) = create_dirs_tracked(parent, &mut created_dirs) {
                rollback(&done, &created_dirs);
                return Err(format!("Could not create folder {}: {e}", parent.display()));
            }
        }
        if let Err(e) = std::fs::rename(&op.from, &op.to) {
            rollback(&done, &created_dirs);
            return Err(format!("Could not rename {}: {e}", op.from.display()));
        }
        done.push(UndoOp {
            from: op.from.clone(),
            to: op.to.clone(),
            was_dir: false,
            show_id: op.show_id,
        });
    }

    // Remove old folders that became empty.
    let mut removed_dirs: Vec<PathBuf> = Vec::new();
    let mut seen_parents: HashSet<PathBuf> = HashSet::new();
    let mut old_parents: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::new(); // (start parent, old show dir, root)
    for op in &chosen {
        if op.kind != OpKind::Video {
            continue;
        }
        if let Some(p) = op.from.parent() {
            if !seen_parents.insert(p.to_path_buf()) {
                continue;
            }
            if let Some(show) = lib.show(op.show_id) {
                old_parents.push((p.to_path_buf(), show.dir.clone(), show.root.clone()));
            }
        }
    }
    for (start, old_dir, root) in old_parents {
        prune_empty_dirs(&start, &old_dir, &root, &mut removed_dirs);
    }

    let mut container_before: Vec<(Id, bool)> = Vec::new();
    for op in &chosen {
        if op.kind == OpKind::Video && !container_before.iter().any(|(id, _)| *id == op.show_id) {
            if let Some(show) = lib.show(op.show_id) {
                container_before.push((show.id, show.container));
            }
        }
    }

    let batch = UndoBatch {
        time: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        label: format!("Renamed {} item(s)", done.len()),
        ops: done,
        created_dirs,
        removed_dirs,
        container_before,
    };

    // Update in-memory model.
    let map: HashMap<PathBuf, PathBuf> = batch.ops.iter().map(|o| (o.from.clone(), o.to.clone())).collect();
    rewrite_paths(lib, &map);
    lib.undo.push(batch.clone());
    if lib.undo.len() > 30 {
        let excess = lib.undo.len() - 30;
        lib.undo.drain(0..excess);
    }
    Ok(batch)
}

fn rollback(done: &[UndoOp], created_dirs: &[PathBuf]) {
    for op in done.iter().rev() {
        let _ = std::fs::rename(&op.to, &op.from);
    }
    for dir in created_dirs.iter().rev() {
        let _ = std::fs::remove_dir(dir);
    }
}

/// Rewrite all paths in the model that appear as keys in `map`.
pub fn rewrite_paths(lib: &mut Library, map: &HashMap<PathBuf, PathBuf>) {
    for show in &mut lib.shows {
        let kind = show.kind_or_guess();
        let mut new_dir: Option<PathBuf> = None;
        for f in &mut show.files {
            if let Some(newp) = map.get(&f.path) {
                f.path = newp.clone();
                if let Ok(rel) = f.path.strip_prefix(&show.root) {
                    f.rel = rel.to_string_lossy().to_string();
                }
                new_dir = if kind == MediaKind::Movie {
                    newp.parent().map(|p| p.to_path_buf())
                } else {
                    newp.parent().map(|p| {
                        let is_season_dir = p
                            .file_name()
                            .and_then(|n| crate::parse::parse_season_dir(&n.to_string_lossy()))
                            .is_some();
                        if is_season_dir {
                            p.parent().map(|g| g.to_path_buf()).unwrap_or_else(|| p.to_path_buf())
                        } else {
                            p.to_path_buf()
                        }
                    })
                };
            }
            for c in &mut f.companions {
                if let Some(nc) = map.get(c) {
                    *c = nc.clone();
                }
            }
        }
        if let Some(d) = new_dir {
            show.dir = d.clone();
            show.container = false;
            if let Some(n) = d.file_name() {
                show.folder_name = n.to_string_lossy().to_string();
            }
        }
    }
}

/// Undo the most recent batch. Returns a human readable summary.
pub fn undo_last(lib: &mut Library) -> Result<String, String> {
    let Some(batch) = lib.undo.pop() else {
        return Err("Nothing to undo.".into());
    };
    let mut map_back: HashMap<PathBuf, PathBuf> = HashMap::new();
    let mut restored = 0usize;
    let mut failures = Vec::new();
    for op in batch.ops.iter().rev() {
        if !op.to.exists() {
            failures.push(format!("missing {}", op.to.display()));
            continue;
        }
        if let Some(parent) = op.from.parent() {
            let mut dummy = Vec::new();
            let _ = create_dirs_tracked(parent, &mut dummy);
        }
        if op.from.exists() && op.from != op.to {
            failures.push(format!("{} already exists", op.from.display()));
            continue;
        }
        match std::fs::rename(&op.to, &op.from) {
            Ok(_) => {
                restored += 1;
                map_back.insert(op.to.clone(), op.from.clone());
            }
            Err(e) => failures.push(format!("{}: {e}", op.from.display())),
        }
    }
    // Recreate removed folders (deepest first was recorded, so reverse to go top-down).
    for d in batch.removed_dirs.iter().rev() {
        let _ = std::fs::create_dir_all(d);
    }
    // Remove folders that were created by the renames, if now empty.
    for d in batch.created_dirs.iter().rev() {
        let _ = std::fs::remove_dir(d);
    }
    rewrite_paths(lib, &map_back);
    for (id, flag) in &batch.container_before {
        if let Some(show) = lib.show_mut(*id) {
            show.container = *flag;
        }
    }
    if failures.is_empty() {
        Ok(format!("Undid {} rename(s).", restored))
    } else {
        // Put the batch back so the user can retry after fixing the problem.
        lib.undo.push(batch);
        Err(format!("Could only undo {} rename(s): {}", restored, failures.join("; ")))
    }
}

/// Build a sample relative path for the settings page so template edits are immediately visible.
#[allow(clippy::too_many_arguments)]
pub fn example_path(
    settings: &Settings,
    kind: MediaKind,
    show: &str,
    year: i32,
    season: u32,
    episode: u32,
    title: &str,
    tvdb_id: Option<u64>,
    tmdb_id: Option<u64>,
) -> String {
    let mut vars: HashMap<&'static str, String> = HashMap::new();
    vars.insert("show", show.to_string());
    vars.insert("year", year.to_string());
    vars.insert("season", season.to_string());
    vars.insert("episode", episode.to_string());
    vars.insert("title", title.to_string());
    vars.insert("abs", episode.to_string());
    vars.insert("tvdbid", tvdb_id.map(|n| n.to_string()).unwrap_or_default());
    vars.insert("tmdbid", tmdb_id.map(|n| n.to_string()).unwrap_or_default());
    vars.insert("imdbid", String::new());

    if kind == MediaKind::Movie {
        let folder = sanitize_component(&expand_template(&settings.movie_folder_template, &vars));
        let mut name = sanitize_component(&expand_template(&settings.movie_file_template, &vars));
        if settings.append_tmdb_id {
            if let Some(id) = tmdb_id {
                name.push_str(&format!(" [tmdbid-{id}]"));
            }
        }
        format!("{show}/... → {folder}/{name}.mkv")
    } else {
        let mut folder = sanitize_component(&expand_template(&settings.show_folder_template, &vars));
        if settings.append_tvdb_id {
            if let Some(id) = tvdb_id {
                folder.push_str(&format!(" [tvdbid-{id}]"));
            }
        }
        let tpl = if kind == MediaKind::Anime {
            &settings.anime_file_template
        } else {
            &settings.tv_file_template
        };
        let season_dir = sanitize_component(&expand_template(&settings.season_folder_template, &vars));
        let file = sanitize_component(&expand_template(tpl, &vars));
        format!("{show}/... → {folder}/{season_dir}/{file}.mkv")
    }
}

/// Preview strings for the settings page.
pub fn template_help() -> &'static str {
    "Placeholders: {show} {year} {season} {episode} {title} {abs} {tvdbid} {tmdbid} {imdbid}\nPadding: {season:02} -> 01, {episode:03} -> 002"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_with_padding() {
        let mut vars = HashMap::new();
        vars.insert("show", "Cowboy Bebop".to_string());
        vars.insert("season", "1".to_string());
        vars.insert("episode", "2".to_string());
        vars.insert("title", "Stray Dog Strut".to_string());
        let out = expand_template("{show} - S{season:02}E{episode:02} - {title}", &vars);
        assert_eq!(out, "Cowboy Bebop - S01E02 - Stray Dog Strut");
    }

    #[test]
    fn cleans_empty_titles() {
        assert_eq!(cleanup_rendered("Show - S01E02 - "), "Show - S01E02");
        assert_eq!(cleanup_rendered("Show ()"), "Show");
    }

    #[test]
    fn sanitizes_illegal_chars() {
        assert_eq!(sanitize_component("Re:Zero / Season 1?"), "Re Zero Season 1");
        assert_eq!(sanitize_component("..."), "Untitled");
    }
}
