use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub type Id = u64;

/// Which metadata provider a match came from.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Tvmaze,
    AniList,
    Tvdb,
    Tmdb,
}

impl Provider {
    pub fn label(self) -> &'static str {
        match self {
            Provider::Tvmaze => "TVmaze",
            Provider::AniList => "AniList",
            Provider::Tvdb => "TheTVDB",
            Provider::Tmdb => "TMDB",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Provider::Tvmaze => "TVmaze",
            Provider::AniList => "AniList",
            Provider::Tvdb => "TVDB",
            Provider::Tmdb => "TMDB",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Provider::Tvmaze => "tvmaze",
            Provider::AniList => "anilist",
            Provider::Tvdb => "tvdb",
            Provider::Tmdb => "tmdb",
        }
    }

    pub fn needs_key(self, settings: &Settings) -> bool {
        match self {
            Provider::Tvdb => settings.tvdb_api_key.trim().is_empty(),
            Provider::Tmdb => settings.tmdb_api_key.trim().is_empty(),
            _ => false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Tv,
    Anime,
    Movie,
    Unknown,
}

impl MediaKind {
    pub fn label(self) -> &'static str {
        match self {
            MediaKind::Tv => "TV show",
            MediaKind::Anime => "Anime",
            MediaKind::Movie => "Movie",
            MediaKind::Unknown => "Unsorted",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct ParsedName {
    pub title: String,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub episode_end: Option<u32>,
    pub year: Option<i32>,
    /// Episode number is absolute (anime style, e.g. "Show - 1075") rather than per-season.
    pub absolute: bool,
    pub tags: Vec<String>,
    /// Trailing text after the episode marker, e.g. "Show - 05 - The Beginning".
    pub episode_title_hint: Option<String>,
    pub raw: String,
    /// 0..100, how sure the parser is about the episode numbers.
    pub confidence: u8,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct MetaEpisode {
    pub season: u32,
    pub number: u32,
    pub title: String,
    pub airdate: Option<String>,
    pub absolute: Option<u32>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MatchInfo {
    pub provider: Provider,
    pub remote_id: u64,
    pub name: String,
    pub year: Option<i32>,
    pub overview: String,
    pub kind: MediaKind,
    pub episodes: Vec<MetaEpisode>,
    pub total_episodes: Option<u32>,
    /// Extra id we can write into names, e.g. TVDB id for a TMDB result.
    pub tvdb_id: Option<u64>,
    pub tmdb_id: Option<u64>,
    pub imdb_id: Option<String>,
    /// Poster / cover image URL from the metadata provider.
    #[serde(default)]
    pub poster_url: Option<String>,
    /// Rating on a 10-point scale (MyAnimeList, AniList, TVmaze, TMDB, ...).
    #[serde(default)]
    pub rating: Option<f32>,
    #[serde(default)]
    pub rating_source: Option<String>,
    #[serde(default)]
    pub rating_votes: Option<u64>,
    #[serde(default)]
    pub genres: Vec<String>,
    /// Studios (anime) or networks / production companies (TV, movies).
    #[serde(default)]
    pub studios: Vec<String>,
    /// Airing status, e.g. "Finished", "Currently airing".
    #[serde(default)]
    pub status: Option<String>,
    /// Episode / movie runtime in minutes.
    #[serde(default)]
    pub runtime: Option<u32>,
    /// Season label such as "Fall 2023".
    #[serde(default)]
    pub season_label: Option<String>,
    /// Original source material, e.g. "Manga", "Light novel", "Original".
    #[serde(default)]
    pub source: Option<String>,
    /// MyAnimeList id / page (for anime).
    #[serde(default)]
    pub mal_id: Option<u64>,
    #[serde(default)]
    pub mal_url: Option<String>,
    #[serde(default)]
    pub anilist_id: Option<u64>,
    /// Main provider page (AniList, TVmaze, TMDB, TheTVDB).
    #[serde(default)]
    pub page_url: Option<String>,
}

impl MatchInfo {
    pub fn episode_title(&self, season: u32, episode: u32) -> Option<&str> {
        self.episodes
            .iter()
            .find(|e| e.season == season && e.number == episode)
            .map(|e| e.title.as_str())
            .filter(|t| !t.trim().is_empty())
    }

    pub fn has_episode(&self, season: u32, episode: u32) -> bool {
        self.episodes
            .iter()
            .any(|e| e.season == season && e.number == episode)
    }

    /// All episodes in broadcast order, used to resolve absolute (anime) numbering.
    pub fn absolute_table(&self) -> Vec<MetaEpisode> {
        let mut eps = self.episodes.clone();
        eps.sort_by_key(|e| (e.season, e.number));
        eps
    }

    pub fn seasons(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.episodes.iter().map(|e| e.season).collect();
        v.sort_unstable();
        v.dedup();
        v
    }
}

/// File size and modification time, used to detect when cached media info is stale.
pub fn file_stamp(path: &Path) -> Option<(u64, Option<u128>)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos());
    Some((meta.len(), mtime))
}

/// Video codec and audio languages inspected once with ffprobe and stored in the
/// library so selecting a show never has to re-scan its files.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CachedMediaInfo {
    pub size: u64,
    pub mtime: Option<u128>,
    pub video_codec: Option<String>,
    pub audio_languages: Vec<String>,
}

impl CachedMediaInfo {
    pub fn is_fresh(&self, path: &Path) -> bool {
        file_stamp(path) == Some((self.size, self.mtime))
    }
}

/// Cached recursive size of a show's folder on disk, including companion files.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CachedDiskSize {
    pub dir: PathBuf,
    pub files: usize,
    pub video_bytes: u64,
    pub bytes: u64,
}

impl CachedDiskSize {
    pub fn is_fresh(&self, show: &ShowItem) -> bool {
        self.dir == show.dir
            && self.files == show.files.len()
            && self.video_bytes == show.total_size()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct EpisodeFile {
    #[allow(dead_code)]
    pub id: Id,
    pub path: PathBuf,
    /// Display path relative to the library root.
    pub rel: String,
    pub size: u64,
    pub ext: String,
    pub parsed: ParsedName,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    /// Season number implied by the folder the file sits in ("Season 2", "S02", ...).
    #[serde(default)]
    pub season_hint: Option<u32>,
    pub title_override: Option<String>,
    pub companions: Vec<PathBuf>,
    pub include: bool,
    /// Set when the user renumbered by hand, so auto-mapping does not stomp it.
    pub manual: bool,
    /// Cached video codec and audio languages, inspected in the background once.
    #[serde(default)]
    pub media_info: Option<CachedMediaInfo>,
}

impl EpisodeFile {
    pub fn display_title<'a>(&'a self, matched: Option<&'a MatchInfo>) -> Option<&'a str> {
        if let Some(t) = self.title_override.as_deref() {
            if !t.trim().is_empty() {
                return Some(t);
            }
        }
        match (matched, self.season, self.episode) {
            (Some(m), Some(s), Some(e)) => m.episode_title(s, e),
            _ => None,
        }
    }

    pub fn size_label(&self) -> String {
        human_size(self.size)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ShowItem {
    #[allow(dead_code)]
    pub id: Id,
    pub root: PathBuf,
    /// Folder that holds the show (or the root itself for loose files).
    pub dir: PathBuf,
    pub folder_name: String,
    pub guess_title: String,
    pub guess_year: Option<i32>,
    pub kind: MediaKind,
    /// Manual per-entity override chosen on the Library tab.
    #[serde(default)]
    pub kind_override: Option<MediaKind>,
    pub matched: Option<MatchInfo>,
    pub files: Vec<EpisodeFile>,
    pub ignored: bool,
    pub notes: String,
    /// True when `dir` is a shared container (loose files in the library root, or a flat
    /// folder such as "Movies" holding several unrelated items). New folders are then
    /// created *inside* `dir` instead of next to it.
    #[serde(default)]
    pub container: bool,
    /// True when the folder/root was not found during the latest scan (e.g. an unplugged
    /// drive). Kept in the library with its match and edits until the user deletes it.
    #[serde(default)]
    pub missing: bool,
    /// Cached total on-disk size of the show folder, computed in the background once.
    #[serde(default)]
    pub disk_size: Option<CachedDiskSize>,
}

impl ShowItem {
    pub fn display_name(&self) -> &str {
        self.matched
            .as_ref()
            .map(|m| m.name.as_str())
            .unwrap_or(self.guess_title.as_str())
    }

    pub fn year(&self) -> Option<i32> {
        self.matched
            .as_ref()
            .and_then(|m| m.year)
            .or(self.guess_year)
    }

    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// Effective season/episode, falling back to parsed data.
    pub fn effective(&self, f: &EpisodeFile) -> (Option<u32>, Option<u32>) {
        (
            f.season.or(f.parsed.season),
            f.episode.or(f.parsed.episode),
        )
    }

    pub fn seasons(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self
            .files
            .iter()
            .filter_map(|f| self.effective(f).0)
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// (owned, available) episodes according to the matched metadata.
    /// `None` when the item is not matched, is a movie, or has no episode list.
    pub fn episode_progress(&self) -> Option<(usize, usize)> {
        let m = self.matched.as_ref()?;
        if self.kind_or_guess() == MediaKind::Movie || m.episodes.is_empty() {
            return None;
        }
        let have: HashSet<(u32, u32)> = self
            .files
            .iter()
            .filter_map(|f| {
                let (s, e) = self.effective(f);
                Some((s?, e?))
            })
            .collect();
        let mut meta: HashSet<(u32, u32)> = HashSet::new();
        for e in &m.episodes {
            meta.insert((e.season, e.number));
        }
        let owned = meta.iter().filter(|key| have.contains(key)).count();
        Some((owned, meta.len()))
    }

    pub fn missing_episodes(&self) -> Vec<MetaEpisode> {
        let Some(m) = &self.matched else {
            return Vec::new();
        };
        let have: Vec<(u32, u32)> = self
            .files
            .iter()
            .filter_map(|f| {
                let (s, e) = self.effective(f);
                Some((s?, e?))
            })
            .collect();
        m.episodes
            .iter()
            .filter(|e| !have.contains(&(e.season, e.number)))
            .cloned()
            .collect()
    }

    /// Kind inferred from the matched metadata and the files, ignoring `kind`.
    pub fn auto_kind(&self) -> MediaKind {
        if let Some(m) = &self.matched {
            return m.kind;
        }
        if self.files.len() == 1
            && self.files[0].parsed.episode.is_none()
            && self.files[0].parsed.year.is_some()
        {
            return MediaKind::Movie;
        }
        if self.files.iter().any(|f| {
            f.parsed.season.is_some() || f.parsed.episode.is_some() || f.season_hint.is_some()
        }) {
            return MediaKind::Tv;
        }
        MediaKind::Unknown
    }

    pub fn kind_or_guess(&self) -> MediaKind {
        if self.kind != MediaKind::Unknown {
            return self.kind;
        }
        self.auto_kind()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Settings {
    pub tv_file_template: String,
    pub anime_file_template: String,
    pub movie_file_template: String,
    pub show_folder_template: String,
    pub season_folder_template: String,
    pub movie_folder_template: String,
    pub append_tvdb_id: bool,
    pub append_tmdb_id: bool,
    pub include_companions: bool,
    pub min_video_mb: u64,
    pub tvdb_api_key: String,
    pub tvdb_pin: String,
    pub tmdb_api_key: String,
    /// Optional MyAnimeList API client id (used for direct MAL lookups when Jikan is slow).
    #[serde(default)]
    pub mal_client_id: String,
    /// Favourite metadata source pre-selected in the match dropdown for TV shows.
    #[serde(default = "default_favorite_tv_source")]
    pub favorite_tv_source: Provider,
    /// Favourite metadata source pre-selected in the match dropdown for anime.
    #[serde(default = "default_favorite_anime_source")]
    pub favorite_anime_source: Provider,
    /// Favourite metadata source pre-selected in the match dropdown for movies.
    #[serde(default = "default_favorite_movie_source")]
    pub favorite_movie_source: Provider,
    pub recursive: bool,
    /// Comma-separated audio languages to keep during audio cleanup, e.g. "eng" or
    /// "eng, jpn". Accepts ISO 639 codes, shorthands or common language names.
    #[serde(default = "default_audio_keep_languages")]
    pub audio_keep_languages: String,
    /// Keep tracks with a missing/unknown/odd language tag instead of removing them.
    #[serde(default = "default_audio_keep_unknown")]
    pub audio_keep_unknown: bool,
}

fn default_audio_keep_languages() -> String {
    "eng".into()
}

fn default_audio_keep_unknown() -> bool {
    true
}

fn default_favorite_tv_source() -> Provider {
    Provider::Tvmaze
}

fn default_favorite_anime_source() -> Provider {
    Provider::AniList
}

fn default_favorite_movie_source() -> Provider {
    Provider::Tmdb
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            tv_file_template: "{show} - S{season:02}E{episode:02} - {title}".into(),
            anime_file_template: "{show} - S{season:02}E{episode:02} - {title}".into(),
            movie_file_template: "{show} ({year})".into(),
            show_folder_template: "{show} ({year})".into(),
            season_folder_template: "Season {season:02}".into(),
            movie_folder_template: "{show} ({year})".into(),
            append_tvdb_id: false,
            append_tmdb_id: true,
            include_companions: true,
            min_video_mb: 10,
            tvdb_api_key: String::new(),
            tvdb_pin: String::new(),
            tmdb_api_key: String::new(),
            mal_client_id: String::new(),
            favorite_tv_source: Provider::Tvmaze,
            favorite_anime_source: Provider::AniList,
            favorite_movie_source: Provider::Tmdb,
            recursive: true,
            audio_keep_languages: default_audio_keep_languages(),
            audio_keep_unknown: default_audio_keep_unknown(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct UndoOp {
    pub from: PathBuf,
    pub to: PathBuf,
    pub was_dir: bool,
    #[serde(default)]
    pub show_id: Id,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct UndoBatch {
    pub time: String,
    pub label: String,
    pub ops: Vec<UndoOp>,
    pub created_dirs: Vec<PathBuf>,
    #[serde(default)]
    pub removed_dirs: Vec<PathBuf>,
    /// Container flag of each touched show before the batch, restored on undo.
    #[serde(default)]
    pub container_before: Vec<(Id, bool)>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Library {
    pub version: u32,
    pub roots: Vec<PathBuf>,
    pub shows: Vec<ShowItem>,
    pub settings: Settings,
    pub next_id: Id,
    pub last_scan: Option<String>,
    #[serde(default)]
    pub undo: Vec<UndoBatch>,
    /// Default kind per library folder ("TV show", "Anime", "Movie"); missing = auto-detect.
    #[serde(default)]
    pub root_kinds: HashMap<String, MediaKind>,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            version: 1,
            roots: Vec::new(),
            shows: Vec::new(),
            settings: Settings::default(),
            next_id: 1,
            last_scan: None,
            undo: Vec::new(),
            root_kinds: HashMap::new(),
        }
    }
}

impl Library {
    pub fn show(&self, id: Id) -> Option<&ShowItem> {
        self.shows.iter().find(|s| s.id == id)
    }

    pub fn show_mut(&mut self, id: Id) -> Option<&mut ShowItem> {
        self.shows.iter_mut().find(|s| s.id == id)
    }

    pub fn total_files(&self) -> usize {
        self.shows.iter().filter(|s| !s.missing).map(|s| s.files.len()).sum()
    }

    pub fn total_size(&self) -> u64 {
        self.shows.iter().filter(|s| !s.missing).map(|s| s.total_size()).sum()
    }

    pub fn matched_count(&self) -> usize {
        self.shows
            .iter()
            .filter(|s| !s.missing && s.matched.is_some())
            .count()
    }

    pub fn add_root(&mut self, path: PathBuf) {
        if !self.roots.iter().any(|r| r == &path) {
            self.roots.push(path);
        }
    }

    pub fn root_key(root: &Path) -> String {
        root.to_string_lossy().to_string()
    }

    /// Folder-wide default kind for a root, or `MediaKind::Unknown` for auto-detect.
    pub fn root_kind(&self, root: &Path) -> MediaKind {
        self.root_kinds
            .get(&Self::root_key(root))
            .copied()
            .unwrap_or(MediaKind::Unknown)
    }

    pub fn set_root_kind(&mut self, root: &Path, kind: MediaKind) {
        let key = Self::root_key(root);
        if kind == MediaKind::Unknown {
            self.root_kinds.remove(&key);
        } else {
            self.root_kinds.insert(key, kind);
        }
    }
}

/// Sum the sizes of every file inside `dir`, recursively (does not follow symlinks).
/// Used to show the show's total disk footprint, including companion files.
pub fn directory_size(dir: &Path) -> u64 {
    fn walk(path: &Path, total: &mut u64) {
        let Ok(rd) = std::fs::read_dir(path) else {
            return;
        };
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if ft.is_dir() {
                walk(&path, total);
            } else if ft.is_file() {
                if let Ok(meta) = entry.metadata() {
                    *total = total.saturating_add(meta.len());
                }
            }
        }
    }
    let mut total = 0;
    walk(dir, &mut total);
    total
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
