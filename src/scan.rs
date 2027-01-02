//! Library scanning: walks library roots, finds video files, parses their names and
//! groups them into shows. Sub-folders of a show folder ("Season 1", "S02", "Part 1",
//! "Cour 2", "01", or arbitrary folders that hold episodes of the parent show) are
//! treated as seasons of that show instead of separate shows.

use crate::model::*;
use crate::parse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

pub const VIDEO_EXTS: &[&str] = &[
    "mkv", "mp4", "avi", "m4v", "mov", "wmv", "flv", "webm", "ts", "m2ts", "mpg", "mpeg", "ogm",
    "ogv", "divx", "rmvb", "3gp", "vob",
];

pub const SUB_EXTS: &[&str] = &["srt", "ass", "ssa", "vtt", "sub", "idx", "sup", "smi"];

const IGNORE_DIRS: &[&str] = &[
    "sample",
    "samples",
    "extras",
    "extra",
    "featurettes",
    "behind the scenes",
    "deleted scenes",
    "interviews",
    "scenes",
    "shorts",
    "trailers",
    "trailer",
    "subs",
    "subtitles",
    "fonts",
    "artwork",
    "lost+found",
    "recycle bin",
    "$recycle.bin",
    "system volume information",
    "node_modules",
    "#recycle",
    "anidb",
    "bdmv",
    "certificate",
    "video_ts",
    "audio_ts",
    "backdrops",
    "metadata",
];

pub fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| VIDEO_EXTS.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn is_subtitle(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUB_EXTS.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

#[derive(Clone)]
struct Raw {
    path: PathBuf,
    root: PathBuf,
    size: u64,
    ext: String,
    parsed: ParsedName,
    season_hint: Option<u32>,
}

#[derive(Default)]
pub struct ScanStats {
    pub shows: usize,
    pub files: usize,
    pub added: usize,
    pub removed: usize,
    /// Previously known shows whose folder/root was not found on this scan.
    pub missing: usize,
}

#[allow(dead_code)]
pub fn scan_library(roots: &[PathBuf], settings: &Settings) -> Vec<ShowItem> {
    scan_library_with_kinds(roots, &HashMap::new(), settings)
}

/// Scan the library roots, applying each root's folder-wide default kind (if any).
pub fn scan_library_with_kinds(
    roots: &[PathBuf],
    root_kinds: &HashMap<String, MediaKind>,
    settings: &Settings,
) -> Vec<ShowItem> {
    let mut items = Vec::new();
    for root in roots {
        if root.is_dir() {
            let default_kind = root_kinds
                .get(&root.to_string_lossy().to_string())
                .copied()
                .unwrap_or(MediaKind::Unknown);
            items.extend(scan_root(root, settings, default_kind));
        }
    }
    items.sort_by(|a, b| {
        a.guess_title
            .to_lowercase()
            .cmp(&b.guess_title.to_lowercase())
            .then_with(|| a.dir.cmp(&b.dir))
    });
    items
}

fn dir_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| p.display().to_string())
}

fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(ca), Some(cb)) => {
                if ca.is_ascii_digit() && cb.is_ascii_digit() {
                    let mut na = String::new();
                    while let Some(&c) = ai.peek() {
                        if c.is_ascii_digit() {
                            na.push(c);
                            ai.next();
                        } else {
                            break;
                        }
                    }
                    let mut nb = String::new();
                    while let Some(&c) = bi.peek() {
                        if c.is_ascii_digit() {
                            nb.push(c);
                            bi.next();
                        } else {
                            break;
                        }
                    }
                    let va: u128 = na.parse().unwrap_or(0);
                    let vb: u128 = nb.parse().unwrap_or(0);
                    if va != vb {
                        return va.cmp(&vb);
                    }
                    if na.len() != nb.len() {
                        return na.len().cmp(&nb.len());
                    }
                } else {
                    let la = ca.to_lowercase().next().unwrap_or(ca);
                    let lb = cb.to_lowercase().next().unwrap_or(cb);
                    if la != lb {
                        return la.cmp(&lb);
                    }
                    ai.next();
                    bi.next();
                }
            }
        }
    }
}

fn common_title(raws: &[Raw]) -> Option<String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for r in raws {
        if !r.parsed.title.is_empty() {
            *counts.entry(r.parsed.title.as_str()).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .max_by_key(|(t, c)| (*c, t.len()))
        .map(|(t, _)| t.to_string())
}

fn title_matches(file_key: &str, folder_key: &str) -> bool {
    if file_key.is_empty() || folder_key.is_empty() {
        return false;
    }
    file_key == folder_key
        || (file_key.len() >= 3 && folder_key.starts_with(file_key))
        || (folder_key.len() >= 3 && file_key.starts_with(folder_key))
}

/// Give every file that sits in a sub-folder of the show (but has no season hint yet) a
/// season number: from the folder name when possible ("Show Arc 2"), otherwise the next
/// free number in natural folder order.
fn assign_missing_seasons(raws: &mut [Raw], show_dir: &Path) {
    let mut used: HashSet<u32> = HashSet::new();
    for r in raws.iter() {
        if let Some(h) = r.season_hint {
            used.insert(h);
        } else if !r.parsed.absolute {
            if let Some(s) = r.parsed.season {
                used.insert(s);
            }
        }
    }
    let mut sub_dirs: Vec<PathBuf> = raws
        .iter()
        .filter(|r| r.season_hint.is_none() && (r.parsed.absolute || r.parsed.season.is_none()))
        .filter_map(|r| r.path.parent().map(|p| p.to_path_buf()))
        .filter(|p| p != show_dir)
        .collect();
    sub_dirs.sort_by(|a, b| natural_cmp(&dir_name(a), &dir_name(b)));
    sub_dirs.dedup();
    if sub_dirs.is_empty() {
        return;
    }
    let mut next = used.iter().copied().max().unwrap_or(0) + 1;
    let mut assigned: HashMap<PathBuf, u32> = HashMap::new();
    for d in sub_dirs {
        let name = dir_name(&d);
        let hint = parse::parse_loose_season(&name)
            .filter(|n| !used.contains(n))
            .unwrap_or_else(|| {
                while used.contains(&next) {
                    next += 1;
                }
                let n = next;
                next += 1;
                n
            });
        used.insert(hint);
        assigned.insert(d, hint);
    }
    for r in raws.iter_mut() {
        if r.season_hint.is_none() {
            if let Some(parent) = r.path.parent() {
                if let Some(&h) = assigned.get(parent) {
                    r.season_hint = Some(h);
                }
            }
        }
    }
}

fn scan_root(root: &Path, settings: &Settings, default_kind: MediaKind) -> Vec<ShowItem> {
    let min_bytes = settings.min_video_mb.saturating_mul(1024 * 1024);
    let max_depth = if settings.recursive { 8 } else { 2 };

    let walker = WalkDir::new(root)
        .max_depth(max_depth)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            if name.starts_with('.') {
                return false;
            }
            if e.file_type().is_dir() {
                let low = name.to_lowercase();
                if IGNORE_DIRS.contains(&low.as_str()) {
                    return false;
                }
            }
            true
        });

    // Candidate show directory -> raw files. Loose files that sit directly in the root
    // (or in a season folder directly in the root) are grouped by parsed title instead.
    let mut candidates: HashMap<PathBuf, Vec<Raw>> = HashMap::new();
    let mut root_groups: HashMap<String, Vec<Raw>> = HashMap::new();

    for entry in walker.flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path().to_path_buf();
        if !is_video(&path) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        if size < min_bytes {
            continue;
        }
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        if stem.to_lowercase().contains("sample") {
            continue;
        }
        let parsed = parse::parse_video_name(&stem);

        // Walk up through season folders ("Season 1", "S02", "Part 1", "01", ...).
        let parent = path.parent().unwrap_or(root).to_path_buf();
        let mut dir = parent.clone();
        let mut hint: Option<u32> = None;
        while dir != root && dir.starts_with(root) {
            let dname = dir_name(&dir);
            if let Some(s) = parse::parse_season_dir(&dname) {
                if hint.is_none() {
                    hint = Some(s);
                }
                match dir.parent() {
                    Some(p) if p != dir => dir = p.to_path_buf(),
                    _ => break,
                }
            } else {
                break;
            }
        }

        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let raw = Raw {
            path,
            root: root.to_path_buf(),
            size,
            ext,
            parsed,
            season_hint: hint,
        };

        if dir == root {
            let tk = parse::title_key(&raw.parsed.title);
            let key = if tk.is_empty() {
                format!("{}|", root.display())
            } else {
                format!("{}|{}|{}", root.display(), tk, raw.parsed.year.unwrap_or(0))
            };
            root_groups.entry(key).or_default().push(raw);
        } else {
            candidates.entry(dir).or_default().push(raw);
        }
    }

    // Sub-folders of a show folder that weren't recognized by name ("Arc One", "Part
    // One", "Movies 1", ...) are folded into the parent folder as seasons when the files
    // inside clearly belong to the parent show:
    //   - the file names carry the parent's title, or
    //   - the parent folder also holds episode files, or
    //   - sibling sub-folders share the parent (we're inside a main show folder, not a
    //     category folder full of unrelated shows - those children own their file titles).
    let all_dirs: HashSet<PathBuf> = candidates.keys().cloned().collect();
    let mut dirs: Vec<PathBuf> = candidates.keys().cloned().collect();
    dirs.sort_by(|a, b| {
        b.components()
            .count()
            .cmp(&a.components().count())
            .then_with(|| natural_cmp(&dir_name(a), &dir_name(b)))
    });
    for dir in dirs {
        let Some(parent) = dir.parent().map(|p| p.to_path_buf()) else { continue };
        if parent == root || !parent.starts_with(root) {
            continue;
        }
        let Some(raws) = candidates.get(&dir) else { continue };
        let parent_key = parse::title_key(&parse::parse_folder_name(&dir_name(&parent)).0);
        let child_key = parse::title_key(&parse::parse_folder_name(&dir_name(&dir)).0);
        let mut titled = 0usize;
        let mut match_parent = 0usize;
        let mut match_child = 0usize;
        let mut has_ep = false;
        for r in raws {
            if r.parsed.episode.is_some() || r.season_hint.is_some() {
                has_ep = true;
            }
            let fk = parse::title_key(&r.parsed.title);
            if !fk.is_empty() && !fk.chars().all(|c| c.is_ascii_digit()) {
                titled += 1;
                if title_matches(&fk, &parent_key) {
                    match_parent += 1;
                }
                if fk == child_key || title_matches(&fk, &child_key) {
                    match_child += 1;
                }
            }
        }
        let child_owns_files = titled > 0 && match_child * 2 > titled && match_child > match_parent;
        let parent_title_evidence = titled > 0 && match_parent * 2 >= titled && match_parent > match_child;
        let parent_exists = candidates.contains_key(&parent);
        let ep_evidence = parent_exists && has_ep && match_child <= match_parent;
        let has_sibling = all_dirs
            .iter()
            .any(|d| d != &dir && d.parent() == Some(parent.as_path()));
        let sibling_evidence = has_sibling && !child_owns_files && titled == 0;
        // Season packs named after the show, e.g. "The.X-Files.S01-S011/The.X-Files.S02.1080p...".
        // The folder name contains both the show title and a season marker, while the
        // parent folder (the show folder) only holds those season folders.
        let folder_season = parse::parse_loose_season(&dir_name(&dir));
        let sibling_season_pack_same_title = all_dirs.iter().any(|d| {
            d != &dir
                && d.parent() == Some(parent.as_path())
                && parse::parse_loose_season(&dir_name(d)).is_some()
                && !child_key.is_empty()
                && parse::title_key(&parse::parse_folder_name(&dir_name(d)).0) == child_key
        });
        let season_pack_of_parent = folder_season.is_some()
            && !child_key.is_empty()
            && (child_key == parent_key || sibling_season_pack_same_title);
        let merge = season_pack_of_parent
            || (!child_owns_files && (parent_title_evidence || ep_evidence || sibling_evidence));
        if merge {
            if let Some(moved) = candidates.remove(&dir) {
                candidates.entry(parent).or_default().extend(moved);
            }
        }
    }

    // (show dir, container flag, files)
    let mut final_groups: Vec<(PathBuf, bool, Vec<Raw>)> = Vec::new();

    for (dir, raws) in candidates {
        let has_ep = raws.iter().any(|r| r.parsed.episode.is_some() || r.season_hint.is_some());
        if !has_ep {
            // A folder that holds several unrelated, unnumbered files (like a flat
            // "Movies" folder) is split into one item per parsed title.
            let mut by_title: HashMap<String, Vec<Raw>> = HashMap::new();
            for r in raws {
                let tk = format!("{}|{}", parse::title_key(&r.parsed.title), r.parsed.year.unwrap_or(0));
                by_title.entry(tk).or_default().push(r);
            }
            if by_title.len() > 1 {
                for (_, rs) in by_title {
                    final_groups.push((dir.clone(), true, rs));
                }
            } else if let Some((_, rs)) = by_title.into_iter().next() {
                final_groups.push((dir, false, rs));
            }
        } else {
            final_groups.push((dir, false, raws));
        }
    }
    for (_, raws) in root_groups {
        final_groups.push((root.to_path_buf(), true, raws));
    }

    let mut items = Vec::new();
    for (show_dir, container, mut raws) in final_groups {
        if raws.is_empty() {
            continue;
        }
        assign_missing_seasons(&mut raws, &show_dir);
        let root_path = raws[0].root.clone();
        let folder_name = dir_name(&show_dir);

        let (mut guess_title, mut guess_year) = if container {
            (String::new(), None)
        } else {
            let (t, y, _) = parse::parse_folder_name(&folder_name);
            (t, y)
        };

        if guess_title.trim().is_empty() {
            guess_title = common_title(&raws).unwrap_or_else(|| folder_name.clone());
        }
        if guess_year.is_none() {
            guess_year = raws.iter().find_map(|r| r.parsed.year);
        }

        let abs_count = raws
            .iter()
            .filter(|r| r.parsed.absolute && r.parsed.episode.is_some())
            .count();
        let explicit_count = raws
            .iter()
            .filter(|r| {
                (!r.parsed.absolute && r.parsed.episode.is_some()) || r.season_hint.is_some()
            })
            .count();
        let has_ep = raws.iter().any(|r| r.parsed.episode.is_some());
        let has_hint = raws.iter().any(|r| r.season_hint.is_some());
        // A pack with both explicit SxxExx files and a few absolute "Episode NN"
        // files is a TV show, not an anime series.
        let guessed_kind = if abs_count > 0 && abs_count > explicit_count {
            MediaKind::Anime
        } else if has_ep || has_hint {
            MediaKind::Tv
        } else if container || raws.len() == 1 {
            MediaKind::Movie
        } else {
            MediaKind::Unknown
        };
        let kind = if default_kind != MediaKind::Unknown {
            default_kind
        } else {
            guessed_kind
        };

        // Cache directory listings for companion lookup.
        let mut dir_cache: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
        let mut files = Vec::new();
        for r in &raws {
            let parent = r.path.parent().unwrap_or(root).to_path_buf();
            let entries = dir_cache.entry(parent.clone()).or_insert_with(|| {
                std::fs::read_dir(&parent)
                    .map(|rd| rd.flatten().map(|e| e.path()).collect())
                    .unwrap_or_default()
            });
            let stem = r
                .path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let companions: Vec<PathBuf> = entries
                .iter()
                .filter(|p| is_subtitle(p) && p.as_path() != r.path.as_path())
                .filter(|p| {
                    let s = p
                        .file_stem()
                        .map(|x| x.to_string_lossy().to_string())
                        .unwrap_or_default();
                    s == stem
                        || (s.starts_with(&stem)
                            && s[stem.len()..]
                                .chars()
                                .next()
                                .map_or(false, |c| ['.', '_', ' ', '-'].contains(&c)))
                })
                .cloned()
                .collect();

            // Season: an explicit SxxExx marker wins, then the folder hint (so anime
            // "Show - 05" inside "Season 2" is S02E05), otherwise nothing - absolute
            // numbering is mapped later once episode metadata is available.
            let season = parse::effective_season(&r.parsed, r.season_hint);
            let episode = r.parsed.episode;

            let rel = r
                .path
                .strip_prefix(&r.root)
                .unwrap_or(&r.path)
                .to_string_lossy()
                .to_string();

            files.push(EpisodeFile {
                id: 0,
                path: r.path.clone(),
                rel,
                size: r.size,
                ext: r.ext.clone(),
                parsed: r.parsed.clone(),
                season,
                episode,
                season_hint: r.season_hint,
                title_override: None,
                companions,
                include: true,
                manual: false,
                media_info: None,
            });
        }

        files.sort_by(|a, b| {
            let ka = (
                a.season.unwrap_or(u32::MAX),
                a.episode.or(a.parsed.episode).unwrap_or(u32::MAX),
                a.path.clone(),
            );
            let kb = (
                b.season.unwrap_or(u32::MAX),
                b.episode.or(b.parsed.episode).unwrap_or(u32::MAX),
                b.path.clone(),
            );
            ka.cmp(&kb)
        });

        let mut notes = String::new();
        if !has_ep && !(container && files.len() == 1) {
            notes = if files.len() == 1 {
                "No episode number found - looks like a movie.".into()
            } else {
                "No episode numbers found in file names - number them manually.".into()
            };
        }

        items.push(ShowItem {
            id: 0,
            root: root_path,
            dir: show_dir,
            folder_name,
            guess_title,
            guess_year,
            kind,
            kind_override: None,
            matched: None,
            files,
            ignored: false,
            notes,
            container,
            missing: false,
            disk_size: None,
        });
    }

    items
}

/// Merge freshly scanned shows into the library, keeping ids, matches and manual edits.
pub fn merge_scan(lib: &mut Library, scanned: Vec<ShowItem>) -> ScanStats {
    let mut old: Vec<ShowItem> = std::mem::take(&mut lib.shows);
    let mut stats = ScanStats::default();
    let mut merged = Vec::new();

    for mut sc in scanned {
        stats.shows += 1;
        stats.files += sc.files.len();
        // Find previous show with the same directory. Container items (loose files or
        // split movie folders) share their directory with other items, so the guessed
        // title has to match as well.
        let mut match_indices: Vec<usize> = Vec::new();
        if let Some(pos) = old.iter().position(|o| {
            o.dir == sc.dir
                && (!(o.container || sc.container)
                    || o.guess_title.eq_ignore_ascii_case(&sc.guess_title))
        }) {
            match_indices.push(pos);
        } else if !sc.container {
            // The item may have absorbed formerly separate sub-folder items (e.g. old
            // scans treated "Show/Season 1" style folders as separate shows).
            for (i, o) in old.iter().enumerate() {
                if o.container || o.root != sc.root {
                    continue;
                }
                if sc.dir.starts_with(&o.dir) || o.dir.starts_with(&sc.dir) {
                    match_indices.push(i);
                }
            }
        }
        if !match_indices.is_empty() {
            let prevs: Vec<ShowItem> = match_indices
                .into_iter()
                .rev()
                .map(|i| old.remove(i))
                .collect();
            let primary = prevs
                .iter()
                .find(|p| p.matched.is_some())
                .or_else(|| prevs.first())
                .expect("at least one previous show");
            sc.id = primary.id;
            sc.matched = primary.matched.clone();
            sc.missing = false;
            sc.kind_override = primary.kind_override;
            let root_default = lib.root_kind(&sc.root);
            sc.kind = primary
                .kind_override
                .or_else(|| (root_default != MediaKind::Unknown).then_some(root_default))
                .or_else(|| primary.matched.as_ref().map(|m| m.kind))
                .unwrap_or(sc.kind);
            sc.ignored = primary.ignored;
            sc.disk_size = primary.disk_size.clone();
            for f in &mut sc.files {
                for pv in &prevs {
                    if let Some(pf) = pv.files.iter().find(|p| p.path == f.path) {
                        f.id = pf.id;
                        f.season = pf.season;
                        f.episode = pf.episode;
                        f.title_override = pf.title_override.clone();
                        f.manual = pf.manual;
                        f.include = pf.include;
                        f.media_info = pf.media_info.clone();
                        break;
                    }
                }
            }
            sc.files.sort_by(|a, b| {
                let ka = (
                    a.season.unwrap_or(u32::MAX),
                    a.episode.or(a.parsed.episode).unwrap_or(u32::MAX),
                    a.path.clone(),
                );
                let kb = (
                    b.season.unwrap_or(u32::MAX),
                    b.episode.or(b.parsed.episode).unwrap_or(u32::MAX),
                    b.path.clone(),
                );
                ka.cmp(&kb)
            });
        }
        merged.push(sc);
    }

    // Anything left over was not found on disk this scan (unplugged drive, removed folder).
    // Keep it with its id, match and manual edits, but mark it as missing/offline so the UI
    // can grey it out until the user explicitly deletes it or the folder comes back.
    stats.removed = old.len();
    stats.missing = old.len();
    for mut o in old {
        o.missing = true;
        merged.push(o);
    }
    merged.sort_by(|a, b| {
        a.guess_title
            .to_lowercase()
            .cmp(&b.guess_title.to_lowercase())
            .then_with(|| a.dir.cmp(&b.dir))
    });
    lib.shows = merged;

    // Assign ids to new shows and files.
    let mut next = lib.next_id;
    for show in &mut lib.shows {
        if show.id == 0 {
            show.id = next;
            next += 1;
            stats.added += 1;
        }
        for f in &mut show.files {
            if f.id == 0 {
                f.id = next;
                next += 1;
            }
        }
    }
    lib.next_id = next;
    lib.last_scan = Some(chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string());
    stats
}
