//! Metadata lookups.
//!
//! Providers:
//!   TVmaze   - TV shows, no API key required
//!   AniList  - anime, no API key required
//!   TheTVDB  - TV shows, requires a free API key (v4)
//!   TMDB     - movies and TV, requires a free API key (v3)

use crate::model::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const UA: &str = "Kurator/0.1 (local collection manager)";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchResult {
    pub provider: Provider,
    pub remote_id: u64,
    pub name: String,
    pub year: Option<i32>,
    pub kind: MediaKind,
    pub overview: String,
    /// Short subtitle shown under the result, e.g. "2001 · Movie · TMDB #129".
    pub extra: String,
    pub tvdb_id: Option<u64>,
    pub tmdb_id: Option<u64>,
    #[serde(default)]
    pub poster_url: Option<String>,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .new_agent()
}

fn agent_with_timeout(secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(secs)))
        .build()
        .new_agent()
}

fn http_get_with_timeout(url: &str, headers: &[(&str, &str)], secs: u64) -> Result<String, String> {
    let mut req = agent_with_timeout(secs)
        .get(url)
        .header("User-Agent", UA)
        .header("Accept", "application/json");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let mut resp = req.call().map_err(|e| friendly_err(e))?;
    resp.body_mut().read_to_string().map_err(|e| format!("read error: {e}"))
}

fn http_get(url: &str, headers: &[(&str, &str)]) -> Result<String, String> {
    http_get_with_timeout(url, headers, 30)
}

fn http_post_json(url: &str, body: &str, headers: &[(&str, &str)]) -> Result<String, String> {
    let mut req = agent()
        .post(url)
        .header("User-Agent", UA)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let mut resp = req.send(body).map_err(|e| friendly_err(e))?;
    resp.body_mut().read_to_string().map_err(|e| format!("read error: {e}"))
}

fn friendly_err(e: ureq::Error) -> String {
    match e {
        ureq::Error::StatusCode(code) => match code {
            401 | 403 => format!("Access denied (HTTP {code}) - check your API key in Settings."),
            404 => "Not found (HTTP 404).".to_string(),
            429 => "Rate limited by the provider (HTTP 429) - try again in a moment.".to_string(),
            _ => format!("Provider returned HTTP {code}."),
        },
        other => format!("Network error: {other}"),
    }
}

fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn strip_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let decoded = out
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn as_u64(v: &serde_json::Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        .or_else(|| v.as_f64().map(|f| f as u64))
}

fn as_i32(v: &serde_json::Value) -> Option<i32> {
    v.as_i64()
        .map(|n| n as i32)
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i32>().ok()))
        .or_else(|| {
            v.as_str().and_then(|s| {
                // "1998-10-24"
                let y = s.get(0..4)?;
                y.parse::<i32>().ok()
            })
        })
}

fn year_of_date(v: &serde_json::Value) -> Option<i32> {
    v.as_str().and_then(|s| s.get(0..4)).and_then(|y| y.parse::<i32>().ok())
}

fn str_field(v: &serde_json::Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max).collect();
        t.push('…');
        t
    }
}

/// Extract names from arrays of `{ "name": "..." }` objects (or plain strings).
fn name_list(v: Option<&serde_json::Value>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = v.and_then(|x| x.as_array()) {
        for item in arr {
            let name = item
                .get("name")
                .and_then(|n| n.as_str())
                .or_else(|| item.as_str())
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            if !name.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(&name)) {
                out.push(name);
            }
        }
    }
    out
}

fn capitalize_word(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn season_label_from(season: Option<&str>, year: Option<i32>) -> Option<String> {
    let season = season?.trim();
    if season.is_empty() {
        return None;
    }
    let cap = capitalize_word(&season.to_lowercase());
    Some(match year {
        Some(y) => format!("{cap} {y}"),
        None => cap,
    })
}

/// Combine two string vectors without duplicates.
fn merge_names(base: &mut Vec<String>, extra: Vec<String>) {
    for name in extra {
        if !name.is_empty() && !base.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
            base.push(name);
        }
    }
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Search a provider. `tmdb_tv` selects TV instead of movies for TMDB.
pub fn search(
    provider: Provider,
    query: &str,
    year: Option<i32>,
    settings: &Settings,
    tmdb_tv: bool,
) -> Result<Vec<SearchResult>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("Type a title to search for.".into());
    }
    match provider {
        Provider::Tvmaze => search_tvmaze(q),
        Provider::AniList => search_anilist(q),
        Provider::Tvdb => search_tvdb(q, settings),
        Provider::Tmdb => search_tmdb(q, year, tmdb_tv, settings),
    }
}

/// Fetch the full record (including episode lists where applicable) for a search result.
pub fn fetch_match(result: &SearchResult, settings: &Settings) -> Result<MatchInfo, String> {
    let mut m = match result.provider {
        Provider::Tvmaze => fetch_tvmaze(result.remote_id),
        Provider::AniList => fetch_anilist(result.remote_id),
        Provider::Tvdb => fetch_tvdb(result.remote_id, settings),
        Provider::Tmdb => {
            if result.kind == MediaKind::Movie {
                fetch_tmdb_movie(result.remote_id, settings)
            } else {
                fetch_tmdb_tv(result.remote_id, settings)
            }
        }
    }?;
    if m.provider == Provider::AniList
        || m.kind == MediaKind::Anime
        || m.genres.iter().any(|g| g.eq_ignore_ascii_case("anime"))
    {
        enrich_with_mal(&mut m, settings);
    }
    Ok(m)
}

// ---------------------------------------------------------------------------
// TVmaze
// ---------------------------------------------------------------------------

fn tvmaze_poster(show: &serde_json::Value) -> Option<String> {
    show.pointer("/image/medium")
        .and_then(|v| v.as_str())
        .or_else(|| show.pointer("/image/original").and_then(|v| v.as_str()))
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

fn search_tvmaze(q: &str) -> Result<Vec<SearchResult>, String> {
    let url = format!("https://api.tvmaze.com/search/shows?q={}", urlencode(q));
    let text = http_get(&url, &[])?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("Bad TVmaze response: {e}"))?;
    let arr = json.as_array().cloned().unwrap_or_default();
    let mut out = Vec::new();
    for item in arr {
        let Some(show) = item.get("show") else { continue };
        let Some(id) = show.get("id").and_then(as_u64) else { continue };
        let name = str_field(show, "name");
        let year = year_of_date(show.get("premiered").unwrap_or(&serde_json::Value::Null));
        let genres: Vec<String> = show
            .get("genres")
            .and_then(|g| g.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();
        let mut extra = Vec::new();
        if let Some(y) = year {
            extra.push(y.to_string());
        }
        let typ = str_field(show, "type");
        if !typ.is_empty() {
            extra.push(typ);
        }
        if !genres.is_empty() {
            extra.push(genres.iter().take(3).cloned().collect::<Vec<_>>().join(", "));
        }
        if let Some(r) = show.pointer("/rating/average").and_then(|v| v.as_f64()) {
            if r > 0.0 {
                extra.push(format!("★ {:.1}", r));
            }
        }
        let kind = if genres.iter().any(|g| g.eq_ignore_ascii_case("anime")) {
            MediaKind::Anime
        } else {
            MediaKind::Tv
        };
        out.push(SearchResult {
            provider: Provider::Tvmaze,
            remote_id: id,
            name,
            year,
            kind,
            overview: truncate_chars(&strip_html(&str_field(show, "summary")), 400),
            extra: extra.join(" · "),
            tvdb_id: show.get("externals").and_then(|e| e.get("thetvdb")).and_then(as_u64),
            tmdb_id: show.get("externals").and_then(|e| e.get("themoviedb")).and_then(as_u64),
            poster_url: tvmaze_poster(show),
        });
    }
    Ok(out)
}

fn fetch_tvmaze(id: u64) -> Result<MatchInfo, String> {
    let show_url = format!("https://api.tvmaze.com/shows/{id}");
    let show_text = http_get(&show_url, &[])?;
    let show: serde_json::Value = serde_json::from_str(&show_text).map_err(|e| format!("Bad TVmaze response: {e}"))?;
    let name = str_field(&show, "name");
    let year = year_of_date(show.get("premiered").unwrap_or(&serde_json::Value::Null))
        .or_else(|| show.get("premiered").and_then(as_i32));
    let genres: Vec<String> = show
        .get("genres")
        .and_then(|g| g.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let is_anime = genres.iter().any(|g| g.eq_ignore_ascii_case("anime"));

    let ep_url = format!("https://api.tvmaze.com/shows/{id}/episodes");
    let ep_text = http_get(&ep_url, &[])?;
    let eps: serde_json::Value = serde_json::from_str(&ep_text).map_err(|e| format!("Bad TVmaze episodes response: {e}"))?;
    let mut episodes = Vec::new();
    for ep in eps.as_array().cloned().unwrap_or_default() {
        let (Some(season), Some(number)) = (
            ep.get("season").and_then(|v| v.as_u64()),
            ep.get("number").and_then(|v| v.as_u64()),
        ) else {
            continue;
        };
        episodes.push(MetaEpisode {
            season: season as u32,
            number: number as u32,
            title: str_field(&ep, "name"),
            airdate: ep.get("airdate").and_then(|v| v.as_str()).map(|s| s.to_string()),
            absolute: None,
        });
    }
    let total = episodes.len() as u32;
    let rating = show
        .pointer("/rating/average")
        .and_then(|v| v.as_f64())
        .map(|f| f as f32)
        .filter(|f| *f > 0.0);
    let mut studios = Vec::new();
    if let Some(net) = show
        .pointer("/network/name")
        .and_then(|v| v.as_str())
        .or_else(|| show.pointer("/webChannel/name").and_then(|v| v.as_str()))
    {
        if !net.trim().is_empty() {
            studios.push(net.trim().to_string());
        }
    }
    let status = str_field(&show, "status").into_empty_none();
    let runtime = show
        .get("averageRuntime")
        .and_then(as_u64)
        .or_else(|| show.get("runtime").and_then(as_u64))
        .filter(|n| *n > 0)
        .map(|n| n as u32);
    let page_url = show
        .get("url")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    Ok(MatchInfo {
        provider: Provider::Tvmaze,
        remote_id: id,
        name,
        year,
        overview: truncate_chars(&strip_html(&str_field(&show, "summary")), 600),
        kind: if is_anime { MediaKind::Anime } else { MediaKind::Tv },
        episodes,
        total_episodes: Some(total),
        tvdb_id: show.get("externals").and_then(|e| e.get("thetvdb")).and_then(as_u64),
        tmdb_id: show.get("externals").and_then(|e| e.get("themoviedb")).and_then(as_u64),
        imdb_id: show.get("externals").and_then(|e| e.get("imdb")).and_then(|v| v.as_str()).map(|s| s.to_string()),
        poster_url: tvmaze_poster(&show),
        rating,
        rating_source: rating.map(|_| "TVmaze".to_string()),
        rating_votes: None,
        genres,
        studios,
        status,
        runtime,
        season_label: None,
        source: None,
        mal_id: None,
        mal_url: None,
        anilist_id: None,
        page_url,
    })
}

// ---------------------------------------------------------------------------
// AniList
// ---------------------------------------------------------------------------

const ANILIST_SEARCH_QUERY: &str = r#"
query ($search: String) {
  Page(perPage: 15) {
    media(search: $search, type: ANIME, sort: SEARCH_MATCH) {
      id
      title { romaji english }
      format
      episodes
      seasonYear
      startDate { year }
      description(asHtml: false)
      averageScore
      coverImage { extraLarge large medium }
    }
  }
}
"#;

const ANILIST_DETAIL_QUERY: &str = r#"
query ($id: Int) {
  Media(id: $id, type: ANIME) {
    id
    idMal
    title { romaji english }
    format
    episodes
    seasonYear
    startDate { year }
    description(asHtml: false)
    coverImage { extraLarge large medium }
    streamingEpisodes { title }
    averageScore
    meanScore
    popularity
    favourites
    genres
    studios { nodes { name } }
    status
    duration
    source
    season
    siteUrl
  }
}
"#;

fn anilist_title(media: &serde_json::Value) -> String {
    let title = media.get("title");
    let eng = title.and_then(|t| t.get("english")).and_then(|v| v.as_str()).unwrap_or("").trim();
    let rom = title.and_then(|t| t.get("romaji")).and_then(|v| v.as_str()).unwrap_or("").trim();
    if !eng.is_empty() {
        eng.to_string()
    } else {
        rom.to_string()
    }
}

fn anilist_cover(m: &serde_json::Value) -> Option<String> {
    m.pointer("/coverImage/extraLarge")
        .and_then(|v| v.as_str())
        .or_else(|| m.pointer("/coverImage/large").and_then(|v| v.as_str()))
        .or_else(|| m.pointer("/coverImage/medium").and_then(|v| v.as_str()))
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

fn anilist_format_label(format: &str) -> String {
    match format {
        "TV" => "TV series".into(),
        "TV_SHORT" => "TV short".into(),
        "MOVIE" => "Movie".into(),
        "OVA" => "OVA".into(),
        "ONA" => "ONA".into(),
        "SPECIAL" => "Special".into(),
        "MUSIC" => "Music video".into(),
        other => other.to_string(),
    }
}

fn search_anilist(q: &str) -> Result<Vec<SearchResult>, String> {
    let body = serde_json::json!({ "query": ANILIST_SEARCH_QUERY, "variables": { "search": q } }).to_string();
    let text = http_post_json("https://graphql.anilist.co", &body, &[])?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("Bad AniList response: {e}"))?;
    if let Some(errors) = json.get("errors").and_then(|e| e.as_array()) {
        if let Some(msg) = errors.first().and_then(|e| e.get("message")).and_then(|m| m.as_str()) {
            return Err(format!("AniList: {msg}"));
        }
    }
    let media = json
        .pointer("/data/Page/media")
        .and_then(|m| m.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for m in media {
        let Some(id) = m.get("id").and_then(as_u64) else { continue };
        let format = str_field(&m, "format");
        let year = m
            .get("seasonYear")
            .and_then(as_i32)
            .or_else(|| m.pointer("/startDate/year").and_then(as_i32));
        let episodes = m.get("episodes").and_then(as_u64).map(|n| n as u32);
        let kind = if format == "MOVIE" { MediaKind::Movie } else { MediaKind::Anime };
        let mut extra = Vec::new();
        if let Some(y) = year {
            extra.push(y.to_string());
        }
        if !format.is_empty() {
            extra.push(anilist_format_label(&format));
        }
        if let Some(n) = episodes {
            extra.push(format!("{n} eps"));
        }
        if let Some(score) = m.get("averageScore").and_then(as_u64) {
            if score > 0 {
                extra.push(format!("★ {:.1}", score as f32 / 10.0));
            }
        }
        out.push(SearchResult {
            provider: Provider::AniList,
            remote_id: id,
            name: anilist_title(&m),
            year,
            kind,
            overview: truncate_chars(&strip_html(&str_field(&m, "description")), 400),
            extra: extra.join(" · "),
            tvdb_id: None,
            tmdb_id: None,
            poster_url: anilist_cover(&m),
        });
    }
    Ok(out)
}

/// Streaming episode titles look like "Episode 12 - The School Interview".
fn parse_streaming_title(raw: &str) -> (Option<u32>, String) {
    let t = raw.trim();
    let lower = t.to_lowercase();
    let mut number = None;
    let mut rest = t;
    for prefix in ["episode ", "ep. ", "ep ", "e"] {
        if let Some(stripped) = lower.strip_prefix(prefix) {
            let digits: String = stripped.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                number = digits.parse::<u32>().ok();
                let consumed = prefix.len() + digits.len();
                rest = t[consumed..].trim();
                break;
            }
        }
    }
    let title = rest
        .trim_start_matches(|c: char| c == '-' || c == ':' || c == '–' || c == '—' || c.is_whitespace())
        .trim()
        .to_string();
    // If only "Episode 5" was there the remainder is empty.
    (number, title)
}

fn fetch_anilist(id: u64) -> Result<MatchInfo, String> {
    let body = serde_json::json!({ "query": ANILIST_DETAIL_QUERY, "variables": { "id": id } }).to_string();
    let text = http_post_json("https://graphql.anilist.co", &body, &[])?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("Bad AniList response: {e}"))?;
    let m = json.pointer("/data/Media").ok_or_else(|| "AniList returned no media.".to_string())?;
    let format = str_field(m, "format");
    let year = m
        .get("seasonYear")
        .and_then(as_i32)
        .or_else(|| m.pointer("/startDate/year").and_then(as_i32));
    let count = m.get("episodes").and_then(as_u64).map(|n| n as u32).unwrap_or(0);
    let streaming: Vec<String> = m
        .get("streamingEpisodes")
        .and_then(|s| s.as_array())
        .map(|a| a.iter().filter_map(|e| e.get("title").and_then(|t| t.as_str()).map(|s| s.to_string())).collect())
        .unwrap_or_default();

    let mut titles: HashMap<u32, String> = HashMap::new();
    for raw in &streaming {
        let (num, title) = parse_streaming_title(raw);
        if let Some(n) = num {
            if !title.is_empty() {
                titles.insert(n, title);
            }
        }
    }
    let total = count.max(streaming.len() as u32);
    let mut episodes = Vec::new();
    if format != "MOVIE" {
        for n in 1..=total {
            episodes.push(MetaEpisode {
                season: 1,
                number: n,
                title: titles.get(&n).cloned().unwrap_or_default(),
                airdate: None,
                absolute: Some(n),
            });
        }
    }
    let kind = if format == "MOVIE" { MediaKind::Movie } else { MediaKind::Anime };
    let id_mal = m.get("idMal").and_then(as_u64);
    let average = m
        .get("averageScore")
        .and_then(as_u64)
        .or_else(|| m.get("meanScore").and_then(as_u64))
        .filter(|n| *n > 0);
    let rating = average.map(|n| n as f32 / 10.0);
    let genres = name_list(m.get("genres"));
    let studios = m
        .pointer("/studios/nodes")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|n| n.get("name").and_then(|x| x.as_str()).map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let status = m
        .get("status")
        .and_then(|v| v.as_str())
        .map(anilist_status_label);
    let runtime = m
        .get("duration")
        .and_then(as_u64)
        .filter(|n| *n > 0)
        .map(|n| n as u32);
    let source = m
        .get("source")
        .and_then(|v| v.as_str())
        .map(anilist_source_label);
    let season_label = anilist_season_label(m.get("season").and_then(|v| v.as_str()), year);
    let page_url = m
        .get("siteUrl")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    Ok(MatchInfo {
        provider: Provider::AniList,
        remote_id: id,
        name: anilist_title(m),
        year,
        overview: truncate_chars(&strip_html(&str_field(m, "description")), 600),
        kind,
        episodes,
        total_episodes: if total > 0 { Some(total) } else { None },
        tvdb_id: None,
        tmdb_id: None,
        imdb_id: None,
        poster_url: anilist_cover(m),
        rating,
        rating_source: rating.map(|_| "AniList".to_string()),
        rating_votes: None,
        genres,
        studios,
        status,
        runtime,
        season_label,
        source,
        mal_id: id_mal,
        mal_url: None,
        anilist_id: Some(id),
        page_url,
    })
}

fn anilist_status_label(status: &str) -> String {
    match status {
        "FINISHED" => "Finished".to_string(),
        "RELEASING" => "Currently airing".to_string(),
        "NOT_YET_RELEASED" => "Not yet aired".to_string(),
        "CANCELLED" => "Cancelled".to_string(),
        "HIATUS" => "On hiatus".to_string(),
        other => capitalize_word(&other.to_lowercase()),
    }
}

fn anilist_source_label(source: &str) -> String {
    match source {
        "ORIGINAL" => "Original".to_string(),
        "MANGA" => "Manga".to_string(),
        "LIGHT_NOVEL" => "Light novel".to_string(),
        "VISUAL_NOVEL" => "Visual novel".to_string(),
        "VIDEO_GAME" => "Video game".to_string(),
        "WEB_NOVEL" => "Web novel".to_string(),
        "LIVE_ACTION" => "Live action".to_string(),
        "NOVEL" => "Novel".to_string(),
        "DOUJINSHI" => "Doujinshi".to_string(),
        "ANIME" => "Anime".to_string(),
        "GAME" => "Game".to_string(),
        "MULTIMEDIA" => "Multimedia".to_string(),
        "OTHER" => "Other".to_string(),
        other => capitalize_word(&other.to_lowercase()),
    }
}

fn anilist_season_label(season: Option<&str>, year: Option<i32>) -> Option<String> {
    let season = season?.trim();
    if season.is_empty() {
        return None;
    }
    let cap = capitalize_word(&season.to_lowercase());
    Some(match year {
        Some(y) => format!("{cap} {y}"),
        None => cap,
    })
}

// ---------------------------------------------------------------------------
// MyAnimeList (via Jikan, or the official API with an optional client id)
// ---------------------------------------------------------------------------

#[derive(Default, Clone, Debug)]
struct MalExtra {
    mal_id: Option<u64>,
    rating: Option<f32>,
    votes: Option<u64>,
    url: Option<String>,
    genres: Vec<String>,
    studios: Vec<String>,
    status: Option<String>,
    runtime: Option<u32>,
    source: Option<String>,
    season_label: Option<String>,
}

fn mal_duration_minutes(s: &str) -> Option<u32> {
    let toks: Vec<&str> = s.split_whitespace().collect();
    let mut total = 0u32;
    let mut found = false;
    for pair in toks.windows(2) {
        if let Ok(n) = pair[0].parse::<u32>() {
            let unit = pair[1].to_lowercase();
            if unit.starts_with("hr") || unit.starts_with("hour") {
                total += n * 60;
                found = true;
            } else if unit.starts_with("min") {
                total += n;
                found = true;
            }
        }
    }
    if found && total > 0 {
        Some(total)
    } else {
        None
    }
}

fn parse_jikan_anime(v: &serde_json::Value) -> MalExtra {
    let source = v
        .get("source")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown"))
        .map(|s| s.to_string());
    MalExtra {
        mal_id: v.get("mal_id").and_then(as_u64),
        rating: v
            .get("score")
            .and_then(|x| x.as_f64())
            .map(|f| f as f32)
            .filter(|f| *f > 0.0),
        votes: v.get("scored_by").and_then(as_u64),
        url: v
            .get("url")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string()),
        genres: name_list(v.get("genres")),
        studios: name_list(v.get("studios")),
        status: v.get("status").and_then(|x| x.as_str()).map(|s| s.to_string()),
        runtime: v.get("duration").and_then(|x| x.as_str()).and_then(mal_duration_minutes),
        source,
        season_label: season_label_from(
            v.get("season").and_then(|x| x.as_str()),
            v.get("year").and_then(as_i32),
        ),
    }
}

const MAL_FIELDS: &str = "title,mean,num_scoring_users,genres,studios,status,average_episode_duration,source,start_season,media_type,num_episodes";

fn parse_mal_official(v: &serde_json::Value, known_id: Option<u64>) -> MalExtra {
    let mal_id = v.get("id").and_then(as_u64).or(known_id);
    let status = v.get("status").and_then(|x| x.as_str()).map(|s| match s {
        "finished_airing" => "Finished".to_string(),
        "currently_airing" => "Currently airing".to_string(),
        "not_yet_aired" => "Not yet aired".to_string(),
        other => capitalize_word(other),
    });
    let source = v
        .get("source")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| match s {
            "light_novel" => "Light novel".to_string(),
            "visual_novel" => "Visual novel".to_string(),
            "video_game" => "Video game".to_string(),
            "web_novel" => "Web novel".to_string(),
            "live_action" => "Live action".to_string(),
            other => capitalize_word(other),
        });
    MalExtra {
        mal_id,
        rating: v
            .get("mean")
            .and_then(|x| x.as_f64())
            .map(|f| f as f32)
            .filter(|f| *f > 0.0),
        votes: v.get("num_scoring_users").and_then(as_u64),
        url: mal_id.map(|id| format!("https://myanimelist.net/anime/{id}")),
        genres: name_list(v.get("genres")),
        studios: name_list(v.get("studios")),
        status,
        runtime: v
            .get("average_episode_duration")
            .and_then(as_u64)
            .filter(|n| *n > 0)
            .map(|n| (n / 60) as u32),
        source,
        season_label: season_label_from(
            v.pointer("/start_season/season").and_then(|x| x.as_str()),
            v.pointer("/start_season/year").and_then(as_i32),
        ),
    }
}

fn jikan_by_id(id: u64) -> Result<MalExtra, String> {
    let url = format!("https://api.jikan.moe/v4/anime/{id}/full");
    let text = http_get_with_timeout(&url, &[], 5)?;
    let json: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("Bad Jikan response: {e}"))?;
    let data = json.get("data").ok_or_else(|| "Jikan returned no anime.".to_string())?;
    Ok(parse_jikan_anime(data))
}

fn jikan_search(title: &str) -> Result<MalExtra, String> {
    let url = format!(
        "https://api.jikan.moe/v4/anime?q={}&limit=1&sfw=true",
        urlencode(title)
    );
    let text = http_get_with_timeout(&url, &[], 5)?;
    let json: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("Bad Jikan response: {e}"))?;
    let first = json
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
        .ok_or_else(|| "Jikan returned no anime.".to_string())?;
    Ok(parse_jikan_anime(first))
}

fn mal_official_get(url: &str, key: &str) -> Result<serde_json::Value, String> {
    let text = http_get_with_timeout(url, &[("X-MAL-CLIENT-ID", key)], 6)?;
    serde_json::from_str(&text).map_err(|e| format!("Bad MyAnimeList response: {e}"))
}

fn mal_official_by_id(id: u64, key: &str) -> Result<MalExtra, String> {
    let url = format!("https://api.myanimelist.net/v2/anime/{id}?fields={MAL_FIELDS}");
    let v = mal_official_get(&url, key)?;
    Ok(parse_mal_official(&v, Some(id)))
}

fn mal_official_search(title: &str, key: &str) -> Result<MalExtra, String> {
    let url = format!(
        "https://api.myanimelist.net/v2/anime?q={}&limit=1&fields={MAL_FIELDS}",
        urlencode(title)
    );
    let v = mal_official_get(&url, key)?;
    let node = v
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
        .and_then(|i| i.get("node"))
        .ok_or_else(|| "MyAnimeList returned no anime.".to_string())?;
    Ok(parse_mal_official(node, None))
}

fn lookup_mal(id: Option<u64>, title: &str, settings: &Settings) -> Option<MalExtra> {
    let key = settings.mal_client_id.trim();
    let has_key = !key.is_empty();
    if let Some(id) = id {
        if has_key {
            if let Ok(x) = mal_official_by_id(id, key) {
                return Some(x);
            }
        }
        if let Ok(x) = jikan_by_id(id) {
            return Some(x);
        }
        return None;
    }
    let title = title.trim();
    if title.is_empty() {
        return None;
    }
    if has_key {
        if let Ok(x) = mal_official_search(title, key) {
            return Some(x);
        }
    }
    jikan_search(title).ok()
}

/// Attach MyAnimeList score and extra metadata (keeps AniList data as fallback).
fn enrich_with_mal(m: &mut MatchInfo, settings: &Settings) {
    let mal = lookup_mal(m.mal_id, &m.name, settings);
    apply_mal(m, mal);
}

fn apply_mal(m: &mut MatchInfo, mal: Option<MalExtra>) {
    if let Some(mal) = mal {
        if mal.mal_id.is_some() {
            m.mal_id = mal.mal_id;
        }
        if let Some(url) = mal.url {
            m.mal_url = Some(url);
        }
        if let Some(score) = mal.rating {
            m.rating = Some(score);
            m.rating_source = Some("MyAnimeList".to_string());
            m.rating_votes = mal.votes;
        }
        merge_names(&mut m.genres, mal.genres);
        merge_names(&mut m.studios, mal.studios);
        if m.status.is_none() {
            m.status = mal.status;
        }
        if m.runtime.is_none() {
            m.runtime = mal.runtime;
        }
        if m.season_label.is_none() {
            m.season_label = mal.season_label;
        }
        if m.source.is_none() {
            m.source = mal.source;
        }
    }
    // Even without a live MyAnimeList lookup, the id from AniList gives a usable link.
    if m.mal_url.is_none() {
        if let Some(id) = m.mal_id {
            m.mal_url = Some(format!("https://myanimelist.net/anime/{id}"));
        }
    }
    if m.anilist_id.is_none() && m.provider == Provider::AniList {
        m.anilist_id = Some(m.remote_id);
    }
}

// ---------------------------------------------------------------------------
// TheTVDB (v4)
// ---------------------------------------------------------------------------

fn tvdb_token(settings: &Settings) -> Result<String, String> {
    static TOKENS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    let key = settings.tvdb_api_key.trim();
    if key.is_empty() {
        return Err("TheTVDB needs a free API key. Add one in Settings, or use TVmaze (no key needed).".into());
    }
    let cache_key = format!("{}|{}", key, settings.tvdb_pin.trim());
    let map = TOKENS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(tok) = map.lock().unwrap().get(&cache_key) {
        return Ok(tok.clone());
    }
    let mut payload = serde_json::json!({ "apikey": key });
    if !settings.tvdb_pin.trim().is_empty() {
        payload["pin"] = serde_json::json!(settings.tvdb_pin.trim());
    }
    let text = http_post_json("https://api4.thetvdb.com/v4/login", &payload.to_string(), &[])?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("Bad TVDB login response: {e}"))?;
    let token = json
        .pointer("/data/token")
        .and_then(|t| t.as_str())
        .ok_or_else(|| "TVDB login failed - check your API key / PIN.".to_string())?
        .to_string();
    map.lock().unwrap().insert(cache_key, token.clone());
    Ok(token)
}

fn search_tvdb(q: &str, settings: &Settings) -> Result<Vec<SearchResult>, String> {
    let token = tvdb_token(settings)?;
    let url = format!("https://api4.thetvdb.com/v4/search?query={}&type=series&limit=15", urlencode(q));
    let text = http_get(&url, &[("Authorization", &format!("Bearer {token}"))])?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("Bad TVDB response: {e}"))?;
    let mut out = Vec::new();
    for item in json.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default() {
        let tvdb_id = item.get("tvdb_id").and_then(as_u64)
            .or_else(|| item.get("objectID").and_then(|o| o.as_str()).and_then(|s| s.rsplit('-').next()).and_then(|s| s.parse::<u64>().ok()));
        let Some(id) = tvdb_id else { continue };
        let ptype = str_field(&item, "primary_type");
        if !ptype.is_empty() && ptype != "series" {
            continue;
        }
        let name = str_field(&item, "name");
        if name.is_empty() {
            continue;
        }
        let year = item.get("year").and_then(as_i32);
        let mut extra = Vec::new();
        if let Some(y) = year {
            extra.push(y.to_string());
        }
        extra.push(format!("TVDB #{id}"));
        let country = str_field(&item, "country");
        if !country.is_empty() {
            extra.push(country);
        }
        out.push(SearchResult {
            provider: Provider::Tvdb,
            remote_id: id,
            name,
            year,
            kind: MediaKind::Tv,
            overview: truncate_chars(&strip_html(&str_field(&item, "overview")), 400),
            extra: extra.join(" · "),
            tvdb_id: Some(id),
            tmdb_id: item.get("remote_ids").and_then(|r| r.as_array()).and_then(|a| {
                a.iter().find(|x| x.get("type").and_then(|t| t.as_i64()) == Some(12)).and_then(|x| x.get("id").and_then(as_u64))
            }),
            poster_url: item
                .get("image_url")
                .and_then(|v| v.as_str())
                .or_else(|| item.get("thumbnail").and_then(|v| v.as_str()))
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string()),
        });
    }
    Ok(out)
}

fn fetch_tvdb(id: u64, settings: &Settings) -> Result<MatchInfo, String> {
    let token = tvdb_token(settings)?;
    let auth = format!("Bearer {token}");
    let series_text = http_get(&format!("https://api4.thetvdb.com/v4/series/{id}/extended"), &[("Authorization", &auth)])?;
    let series: serde_json::Value = serde_json::from_str(&series_text).map_err(|e| format!("Bad TVDB response: {e}"))?;
    let data = series.get("data").cloned().unwrap_or(serde_json::Value::Null);
    let name = str_field(&data, "name");
    let year = data.get("year").and_then(as_i32).or_else(|| year_of_date(data.get("firstAired").unwrap_or(&serde_json::Value::Null)));

    let mut episodes: Vec<MetaEpisode> = Vec::new();
    let mut next: Option<String> = Some(format!("https://api4.thetvdb.com/v4/series/{id}/episodes/default?page=0"));
    let mut pages = 0;
    while let Some(url) = next.take() {
        pages += 1;
        if pages > 30 {
            break;
        }
        let text = http_get(&url, &[("Authorization", &auth)])?;
        let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("Bad TVDB episodes response: {e}"))?;
        let page_data = json.get("data").cloned().unwrap_or(serde_json::Value::Null);
        for ep in page_data.get("episodes").and_then(|e| e.as_array()).cloned().unwrap_or_default() {
            let (Some(season), Some(number)) = (ep.get("seasonNumber").and_then(as_u64), ep.get("number").and_then(as_u64)) else { continue };
            episodes.push(MetaEpisode {
                season: season as u32,
                number: number as u32,
                title: str_field(&ep, "name"),
                airdate: ep.get("airdate").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string()),
                absolute: ep.get("absoluteNumber").and_then(as_u64).map(|n| n as u32),
            });
        }
        next = json
            .pointer("/links/next")
            .or_else(|| page_data.pointer("/links/next"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
    }
    let total = episodes.len() as u32;
    let genres = name_list(data.get("genres"));
    let mut studios = Vec::new();
    for key in ["originalNetwork", "latestNetwork", "network"] {
        if let Some(name) = data.pointer(&format!("/{key}/name")).and_then(|v| v.as_str()) {
            let name = name.trim();
            if !name.is_empty() && !studios.iter().any(|s: &String| s.eq_ignore_ascii_case(name)) {
                studios.push(name.to_string());
            }
        }
    }
    let status = data
        .pointer("/status/name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let runtime = data
        .get("averageRuntime")
        .and_then(as_u64)
        .or_else(|| data.get("runtime").and_then(as_u64))
        .filter(|n| *n > 0)
        .map(|n| n as u32);
    let page_url = Some(format!("https://thetvdb.com/?tab=series&id={id}"));
    Ok(MatchInfo {
        provider: Provider::Tvdb,
        remote_id: id,
        name,
        year,
        overview: truncate_chars(&strip_html(&str_field(&data, "overview")), 600),
        kind: MediaKind::Tv,
        episodes,
        total_episodes: Some(total),
        tvdb_id: Some(id),
        tmdb_id: data.get("remoteIds").and_then(|r| r.as_array()).and_then(|a| {
            a.iter().find(|x| x.get("sourceName").and_then(|s| s.as_str()) == Some("TheMovieDB.com")).and_then(|x| x.get("id").and_then(as_u64))
        }),
        imdb_id: str_field(&data, "imdbId").into_empty_none(),
        poster_url: data
            .get("image")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string()),
        rating: None,
        rating_source: None,
        rating_votes: None,
        genres,
        studios,
        status,
        runtime,
        season_label: None,
        source: None,
        mal_id: None,
        mal_url: None,
        anilist_id: None,
        page_url,
    })
}

trait EmptyNone {
    fn into_empty_none(self) -> Option<String>;
}
impl EmptyNone for String {
    fn into_empty_none(self) -> Option<String> {
        if self.trim().is_empty() { None } else { Some(self) }
    }
}

// ---------------------------------------------------------------------------
// TMDB (v3)
// ---------------------------------------------------------------------------

fn tmdb_key(settings: &Settings) -> Result<String, String> {
    let key = settings.tmdb_api_key.trim();
    if key.is_empty() {
        return Err("TMDB needs a free API key. Add one in Settings.".into());
    }
    Ok(key.to_string())
}

fn tmdb_poster(item: &serde_json::Value) -> Option<String> {
    item.get("poster_path")
        .and_then(|v| v.as_str())
        .filter(|p| !p.is_empty())
        .map(|p| format!("https://image.tmdb.org/t/p/w342{p}"))
}

fn search_tmdb(q: &str, year: Option<i32>, tv: bool, settings: &Settings) -> Result<Vec<SearchResult>, String> {
    let key = tmdb_key(settings)?;
    let (path, kind) = if tv { ("search/tv", MediaKind::Tv) } else { ("search/movie", MediaKind::Movie) };
    let mut url = format!("https://api.themoviedb.org/3/{path}?api_key={}&query={}&include_adult=false", urlencode(&key), urlencode(q));
    if let Some(y) = year {
        if tv {
            url.push_str(&format!("&first_air_date_year={y}"));
        } else {
            url.push_str(&format!("&year={y}"));
        }
    }
    let text = http_get(&url, &[])?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("Bad TMDB response: {e}"))?;
    let mut out = Vec::new();
    for item in json.get("results").and_then(|r| r.as_array()).cloned().unwrap_or_default() {
        let Some(id) = item.get("id").and_then(as_u64) else { continue };
        let name = if tv { str_field(&item, "name") } else { str_field(&item, "title") };
        if name.is_empty() {
            continue;
        }
        let year = year_of_date(if tv { item.get("first_air_date").unwrap_or(&serde_json::Value::Null) } else { item.get("release_date").unwrap_or(&serde_json::Value::Null) });
        let mut extra = Vec::new();
        if let Some(y) = year {
            extra.push(y.to_string());
        }
        extra.push(if tv { "TV".into() } else { "Movie".into() });
        extra.push(format!("TMDB #{id}"));
        if let Some(r) = item.get("vote_average").and_then(|v| v.as_f64()) {
            if r > 0.0 {
                extra.push(format!("★ {:.1}", r));
            }
        }
        out.push(SearchResult {
            provider: Provider::Tmdb,
            remote_id: id,
            name,
            year,
            kind,
            overview: truncate_chars(&str_field(&item, "overview"), 400),
            extra: extra.join(" · "),
            tvdb_id: None,
            tmdb_id: Some(id),
            poster_url: tmdb_poster(&item),
        });
    }
    Ok(out)
}

fn fetch_tmdb_movie(id: u64, settings: &Settings) -> Result<MatchInfo, String> {
    let key = tmdb_key(settings)?;
    let url = format!("https://api.themoviedb.org/3/movie/{id}?api_key={}&append_to_response=external_ids", urlencode(&key));
    let text = http_get(&url, &[])?;
    let m: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("Bad TMDB response: {e}"))?;
    let imdb = m.get("imdb_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string())
        .or_else(|| m.pointer("/external_ids/imdb_id").and_then(|v| v.as_str()).map(|s| s.to_string()));
    let rating = m
        .get("vote_average")
        .and_then(|v| v.as_f64())
        .map(|f| f as f32)
        .filter(|f| *f > 0.0);
    let votes = m.get("vote_count").and_then(as_u64).filter(|n| *n > 0);
    let genres = name_list(m.get("genres"));
    let studios = name_list(m.get("production_companies"));
    let status = str_field(&m, "status").into_empty_none();
    let runtime = m.get("runtime").and_then(as_u64).filter(|n| *n > 0).map(|n| n as u32);
    let page_url = Some(format!("https://www.themoviedb.org/movie/{id}"));
    Ok(MatchInfo {
        provider: Provider::Tmdb,
        remote_id: id,
        name: str_field(&m, "title"),
        year: year_of_date(m.get("release_date").unwrap_or(&serde_json::Value::Null)),
        overview: truncate_chars(&str_field(&m, "overview"), 600),
        kind: MediaKind::Movie,
        episodes: Vec::new(),
        total_episodes: None,
        tvdb_id: None,
        tmdb_id: Some(id),
        imdb_id: imdb,
        poster_url: tmdb_poster(&m),
        rating,
        rating_source: rating.map(|_| "TMDB".to_string()),
        rating_votes: votes,
        genres,
        studios,
        status,
        runtime,
        season_label: None,
        source: None,
        mal_id: None,
        mal_url: None,
        anilist_id: None,
        page_url,
    })
}

fn fetch_tmdb_tv(id: u64, settings: &Settings) -> Result<MatchInfo, String> {
    let key = tmdb_key(settings)?;
    let url = format!("https://api.themoviedb.org/3/tv/{id}?api_key={}&append_to_response=external_ids", urlencode(&key));
    let text = http_get(&url, &[])?;
    let m: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("Bad TMDB response: {e}"))?;
    let name = str_field(&m, "name");
    let mut episodes = Vec::new();
    let seasons = m.get("seasons").and_then(|s| s.as_array()).cloned().unwrap_or_default();
    for s in seasons {
        let Some(sn) = s.get("season_number").and_then(as_u64) else { continue };
        if sn > 60 {
            continue;
        }
        let ep_count = s.get("episode_count").and_then(as_u64).unwrap_or(0);
        if ep_count == 0 {
            continue;
        }
        let surl = format!("https://api.themoviedb.org/3/tv/{id}/season/{sn}?api_key={}", urlencode(&key));
        let stext = match http_get(&surl, &[]) {
            Ok(t) => t,
            Err(_) => continue,
        };
        let sj: serde_json::Value = serde_json::from_str(&stext).unwrap_or(serde_json::Value::Null);
        for ep in sj.get("episodes").and_then(|e| e.as_array()).cloned().unwrap_or_default() {
            let (Some(season), Some(number)) = (ep.get("season_number").and_then(as_u64), ep.get("episode_number").and_then(as_u64)) else { continue };
            episodes.push(MetaEpisode {
                season: season as u32,
                number: number as u32,
                title: str_field(&ep, "name"),
                airdate: ep.get("air_date").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string()),
                absolute: None,
            });
        }
    }
    let total = episodes.len() as u32;
    let tvdb_id = m.pointer("/external_ids/tvdb_id").and_then(as_u64).filter(|n| *n != 0);
    let imdb = m.pointer("/external_ids/imdb_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string());
    let rating = m
        .get("vote_average")
        .and_then(|v| v.as_f64())
        .map(|f| f as f32)
        .filter(|f| *f > 0.0);
    let votes = m.get("vote_count").and_then(as_u64).filter(|n| *n > 0);
    let genres = name_list(m.get("genres"));
    let mut studios = name_list(m.get("networks"));
    merge_names(&mut studios, name_list(m.get("production_companies")));
    let status = str_field(&m, "status").into_empty_none();
    let runtime = m
        .get("episode_run_time")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(as_u64)
        .filter(|n| *n > 0)
        .or_else(|| m.pointer("/last_episode_to_air/runtime").and_then(as_u64).filter(|n| *n > 0))
        .map(|n| n as u32);
    let page_url = Some(format!("https://www.themoviedb.org/tv/{id}"));
    Ok(MatchInfo {
        provider: Provider::Tmdb,
        remote_id: id,
        name,
        year: year_of_date(m.get("first_air_date").unwrap_or(&serde_json::Value::Null)),
        overview: truncate_chars(&str_field(&m, "overview"), 600),
        kind: MediaKind::Tv,
        episodes,
        total_episodes: Some(total),
        tvdb_id,
        tmdb_id: Some(id),
        imdb_id: imdb,
        poster_url: tmdb_poster(&m),
        rating,
        rating_source: rating.map(|_| "TMDB".to_string()),
        rating_votes: votes,
        genres,
        studios,
        status,
        runtime,
        season_label: None,
        source: None,
        mal_id: None,
        mal_url: None,
        anilist_id: None,
        page_url,
    })
}

// ---------------------------------------------------------------------------
// Posters
// ---------------------------------------------------------------------------

/// Download (or read from the poster cache), decode and downscale a poster image.
/// Returns width, height and RGBA8 pixels ready for `egui::ColorImage`.
pub fn fetch_poster_rgba(url: &str) -> Result<(usize, usize, Vec<u8>), String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("empty poster URL".into());
    }
    if let Some(bytes) = crate::persist::load_cached_poster(url) {
        if let Ok(decoded) = decode_poster(&bytes) {
            return Ok(decoded);
        }
    }
    let mut resp = agent()
        .get(url)
        .header("User-Agent", UA)
        .header("Accept", "image/jpeg,image/png,image/*;q=0.8")
        .call()
        .map_err(friendly_err)?;
    let bytes = resp
        .body_mut()
        .read_to_vec()
        .map_err(|e| format!("image download error: {e}"))?;
    if bytes.is_empty() {
        return Err("empty image".into());
    }
    let decoded = decode_poster(&bytes)?;
    crate::persist::store_cached_poster(url, &bytes);
    Ok(decoded)
}

fn decode_poster(bytes: &[u8]) -> Result<(usize, usize, Vec<u8>), String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("image decode error: {e}"))?;
    let img = if img.width() > 420 || img.height() > 640 {
        img.thumbnail(400, 620)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok((w as usize, h as usize, rgba.into_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_jikan_anime_payload() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{
                "mal_id": 154587,
                "score": 9.07,
                "scored_by": 123456,
                "url": "https://myanimelist.net/anime/154587",
                "genres": [{"name": "Adventure"}, {"name": "Drama"}],
                "studios": [{"name": "Madhouse"}],
                "status": "Finished Airing",
                "duration": "24 min per ep",
                "source": "Manga",
                "season": "fall",
                "year": 2023
            }"#,
        )
        .unwrap();
        let mal = parse_jikan_anime(&v);
        assert_eq!(mal.mal_id, Some(154587));
        assert_eq!(mal.rating, Some(9.07));
        assert_eq!(mal.votes, Some(123456));
        assert_eq!(mal.runtime, Some(24));
        assert_eq!(mal.genres, vec!["Adventure", "Drama"]);
        assert_eq!(mal.studios, vec!["Madhouse"]);
        assert_eq!(mal.status.as_deref(), Some("Finished Airing"));
        assert_eq!(mal.source.as_deref(), Some("Manga"));
        assert_eq!(mal.season_label.as_deref(), Some("Fall 2023"));
        assert_eq!(mal_duration_minutes("1 hr 52 min"), Some(112));
    }

    #[test]
    fn parses_official_mal_payload() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{
                "id": 154587,
                "mean": 9.07,
                "num_scoring_users": 1234,
                "genres": [{"id": 1, "name": "Adventure"}],
                "studios": [{"id": 2, "name": "Madhouse"}],
                "status": "finished_airing",
                "average_episode_duration": 1440,
                "source": "manga",
                "start_season": {"year": 2023, "season": "fall"}
            }"#,
        )
        .unwrap();
        let mal = parse_mal_official(&v, None);
        assert_eq!(mal.mal_id, Some(154587));
        assert_eq!(mal.rating, Some(9.07));
        assert_eq!(mal.votes, Some(1234));
        assert_eq!(mal.url.as_deref(), Some("https://myanimelist.net/anime/154587"));
        assert_eq!(mal.runtime, Some(24));
        assert_eq!(mal.status.as_deref(), Some("Finished"));
        assert_eq!(mal.source.as_deref(), Some("Manga"));
        assert_eq!(mal.season_label.as_deref(), Some("Fall 2023"));
    }

    #[test]
    fn mal_enrichment_falls_back_to_anilist_data() {
        let mut m = MatchInfo {
            provider: Provider::AniList,
            remote_id: 154587,
            name: "Frieren".into(),
            year: Some(2023),
            overview: String::new(),
            kind: MediaKind::Anime,
            episodes: Vec::new(),
            total_episodes: Some(28),
            tvdb_id: None,
            tmdb_id: None,
            imdb_id: None,
            poster_url: None,
            rating: Some(9.0),
            rating_source: Some("AniList".into()),
            rating_votes: None,
            genres: vec!["Adventure".into()],
            studios: vec!["Madhouse".into()],
            status: Some("Finished".into()),
            runtime: Some(24),
            season_label: Some("Fall 2023".into()),
            source: Some("Manga".into()),
            mal_id: Some(52991),
            mal_url: None,
            anilist_id: Some(154587),
            page_url: None,
        };
        // No network result: AniList score stays and a MAL link is still built.
        apply_mal(&mut m, None);
        assert_eq!(m.rating, Some(9.0));
        assert_eq!(m.rating_source.as_deref(), Some("AniList"));
        assert_eq!(m.mal_url.as_deref(), Some("https://myanimelist.net/anime/52991"));
        assert_eq!(m.anilist_id, Some(154587));

        // A live MAL result replaces the score and merges lists without duplicates.
        apply_mal(
            &mut m,
            Some(MalExtra {
                mal_id: Some(52991),
                rating: Some(9.07),
                votes: Some(400_000),
                url: Some("https://myanimelist.net/anime/52991".into()),
                genres: vec!["Adventure".into(), "Drama".into()],
                studios: vec!["Madhouse".into()],
                status: Some("Finished Airing".into()),
                runtime: Some(24),
                source: Some("Manga".into()),
                season_label: Some("Fall 2023".into()),
            }),
        );
        assert_eq!(m.rating, Some(9.07));
        assert_eq!(m.rating_source.as_deref(), Some("MyAnimeList"));
        assert_eq!(m.rating_votes, Some(400_000));
        assert_eq!(m.genres, vec!["Adventure", "Drama"]);
        assert_eq!(m.studios, vec!["Madhouse"]);
        assert_eq!(m.status.as_deref(), Some("Finished"));
    }
}
