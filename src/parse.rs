//! Filename / folder name parsing.
//!
//! Handles the naming styles found in anime, TV and movie libraries:
//!   Show.Name.S01E02.1080p.WEB-DL.mkv
//!   [SubsPlease] Show Name - 05 (1080p) [ABCD1234].mkv
//!   Show 1x02.mkv
//!   Show - Episode 3 - Title.mkv
//!   Movie.Name.2019.2160p.BluRay.mkv

use crate::model::ParsedName;

const TAGS: &[&str] = &[
    "480p", "540p", "576p", "720p", "1080p", "1080i", "2160p", "4320p", "4k", "8k", "uhd", "hd",
    "sd", "web", "webdl", "webrip", "web-dl", "web-rip", "bluray", "blu-ray", "bdrip", "brrip",
    "dvdrip", "dvd", "hdtv", "hdrip", "remux", "x264", "x265", "h264", "h265", "hevc", "avc",
    "av1", "vp9", "xvid", "divx", "aac", "aac2", "ac3", "eac3", "dts", "dtshd", "truehd", "atmos",
    "flac", "opus", "mp3", "ddp", "dd", "dd5", "10bit", "8bit", "12bit",
    "hdr", "hdr10", "hdr10+", "dv", "dovi", "dolby", "vision", "sdr", "dual", "audio", "multi",
    "multisub", "subs", "sub", "eng", "jpn", "japanese", "english", "dub", "uncensored", "censored",
    "repack", "proper", "internal", "batch", "complete", "amzn", "nf", "cr", "crunchyroll", "hulu",
    "dsnp", "atvp", "hmax", "pcok", "stan", "itunes", "ma", "v2", "v3", "v4", "remastered", "extended",
    "unrated", "directors", "cut", "imax", "limited", "retail", "hybrid",
];

const VIDEO_TAG_PREFIXES: &[&str] = &[
    "x26", "h26", "avc", "hevc", "aac", "ac3", "eac3", "ddp", "dts", "web", "blu", "bd", "hd",
    "uhd", "dvd", "10bit", "8bit", "12bit",
];

pub fn parse_video_name(stem: &str) -> ParsedName {
    let raw = stem.to_string();
    let year = extract_year(stem);

    // Drop bracketed groups (release groups, checksums, tags). Then strip known tags.
    let no_brackets = remove_bracket_groups(stem);
    let mut working = normalize_separators(&no_brackets);
    let mut tags = Vec::new();

    working = strip_tags(&working, &mut tags);
    working = collapse_spaces(&working);
    working = trim_separators(&working);

    let mut parsed = ParsedName {
        raw,
        year,
        tags,
        confidence: 25,
        ..Default::default()
    };

    // --- SxxExx style -----------------------------------------------------
    if let Some(found) = find_season_episode(&working) {
        let (start, end, season, episode, episode_end) = found;
        let before = &working[..start];
        let after = &working[end..];
        parsed.title = clean_title(before);
        parsed.season = season;
        parsed.episode = episode;
        parsed.episode_end = episode_end;
        parsed.absolute = false;
        parsed.confidence = if season.is_some() && episode.is_some() { 96 } else { 80 };
        parsed.episode_title_hint = clean_hint(after);
        if !parsed.title.is_empty() {
            return parsed;
        }
    }

    // --- 1x02 style -------------------------------------------------------
    if let Some((start, end, season, episode)) = find_nxm(&working) {
        let before = &working[..start];
        let after = &working[end..];
        parsed.title = clean_title(before);
        parsed.season = Some(season);
        parsed.episode = Some(episode);
        parsed.absolute = false;
        parsed.confidence = 92;
        parsed.episode_title_hint = clean_hint(after);
        if !parsed.title.is_empty() {
            return parsed;
        }
    }

    // --- "Season 1 Episode 2" / "Episode 5" ------------------------------
    if let Some(found) = find_word_episode(&working) {
        let (start, end, season, episode) = found;
        parsed.title = clean_title(&working[..start]);
        parsed.season = season;
        parsed.episode = Some(episode);
        parsed.absolute = season.is_none();
        parsed.confidence = if season.is_some() { 88 } else { 72 };
        parsed.episode_title_hint = clean_hint(&working[end..]);
        if !parsed.title.is_empty() {
            return parsed;
        }
    }

    // --- "Show - 05" (anime absolute) ------------------------------------
    if let Some((start, end, number)) = find_dash_number(&working) {
        let before = &working[..start];
        let after = &working[end..];
        parsed.title = clean_title(before);
        parsed.season = Some(1);
        parsed.episode = Some(number);
        parsed.absolute = true;
        parsed.confidence = 80;
        parsed.episode_title_hint = clean_hint(after);
        if !parsed.title.is_empty() {
            return parsed;
        }
    }

    // --- trailing number: "Show 05" --------------------------------------
    if let Some((start, number)) = find_trailing_number(&working) {
        parsed.title = clean_title(&working[..start]);
        if !parsed.title.is_empty() {
            parsed.season = Some(1);
            parsed.episode = Some(number);
            parsed.absolute = true;
            parsed.confidence = 55;
            return parsed;
        }
    }

    // --- no episode: a movie, or an unsorted file ------------------------
    parsed.title = clean_title(&working);
    parsed.episode_title_hint = None;
    if parsed.title.is_empty() {
        parsed.title = clean_title(stem);
    }
    parsed.confidence = if parsed.year.is_some() { 40 } else { 20 };
    parsed
}

/// Parse a folder name into (title, year, season hint).
pub fn parse_folder_name(name: &str) -> (String, Option<i32>, Option<u32>) {
    let year = extract_year(name);
    let season = parse_season_folder(name);
    let no_brackets = remove_bracket_groups(name);
    let mut working = normalize_separators(&no_brackets);
    let mut tags = Vec::new();
    working = strip_tags(&working, &mut tags);

    // Remove a season marker from anywhere in the title ("Show S02", "Season 2 Show").
    if let Some((start, end, _)) = find_season_only(&working) {
        let before = working[..start].trim().to_string();
        let after = working[end..].trim().to_string();
        working = match (before.is_empty(), after.is_empty()) {
            (true, true) => String::new(),
            (true, false) => after,
            (false, true) => before,
            (false, false) => format!("{before} {after}"),
        };
    }

    // Drop year token, trailing "Complete"/"Batch".
    if let Some(y) = year {
        let ys = y.to_string();
        let parts: Vec<&str> = working.split_whitespace().collect();
        let remaining: Vec<&str> = parts.iter().copied().filter(|t| *t != ys).collect();
        if !remaining.is_empty() {
            working = remaining.join(" ");
        }
    }
    for junk in ["complete", "batch", "collection"] {
        let lower = working.to_lowercase();
        if lower.ends_with(junk) {
            working.truncate(working.len() - junk.len());
        }
    }

    let title = clean_title(&working);
    let title = if title.is_empty() {
        clean_title(name)
    } else {
        title
    };
    (title, year, season)
}

/// "Season 1" -> 1, "S01" -> 1, "Specials" -> 0, "Series 2" -> 2.
pub fn parse_season_folder(name: &str) -> Option<u32> {
    let cleaned = remove_bracket_groups(name);
    let working = normalize_separators(&cleaned);
    let tokens: Vec<String> = working
        .split_whitespace()
        .map(|t| t.to_lowercase())
        .collect();
    if tokens.is_empty() {
        return None;
    }
    for (i, tok) in tokens.iter().enumerate() {
        if tok == "season" || tok == "series" {
            if let Some(next) = tokens.get(i + 1) {
                if let Ok(n) = next.trim_matches(|c: char| !c.is_ascii_digit()).parse::<u32>() {
                    return Some(n);
                }
            }
        }
        if tok == "specials" || tok == "special" {
            return Some(0);
        }
        if let Some(rest) = tok.strip_prefix('s') {
            if rest.len() <= 2 && rest.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(n) = rest.parse::<u32>() {
                    return Some(n);
                }
            }
        }
        // Season ranges such as "S01-S011" or "S1-3" start at the first season.
        if let Some(n) = parse_season_range_token(tok) {
            return Some(n);
        }
    }
    None
}

/// "s01-s011" / "s1-3" -> first season number.
fn parse_season_range_token(tok: &str) -> Option<u32> {
    let (a, b) = tok.split_once('-')?;
    let a = a.strip_prefix('s')?;
    let b = b.strip_prefix('s').unwrap_or(b);
    if a.is_empty() || b.is_empty() || a.len() > 2 || b.len() > 3 {
        return None;
    }
    if !a.chars().all(|c| c.is_ascii_digit()) || !b.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let start: u32 = a.parse().ok()?;
    let end: u32 = b.parse().ok()?;
    if start <= end && end <= 200 {
        Some(start)
    } else {
        None
    }
}

fn word_number(tok: &str) -> Option<u32> {
    match tok {
        "zero" => Some(0),
        "one" | "first" => Some(1),
        "two" | "second" => Some(2),
        "three" | "third" => Some(3),
        "four" | "fourth" => Some(4),
        "five" | "fifth" => Some(5),
        "six" | "sixth" => Some(6),
        "seven" | "seventh" => Some(7),
        "eight" | "eighth" => Some(8),
        "nine" | "ninth" => Some(9),
        "ten" | "tenth" => Some(10),
        "eleven" | "eleventh" => Some(11),
        "twelve" | "twelfth" => Some(12),
        _ => None,
    }
}

/// Parse a number token like "01", "2", "3rd", "two", "2nd" into a small season number.
fn season_number_token(tok: &str) -> Option<u32> {
    let digits: String = tok.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() && digits.len() <= 3 {
        // Reject tokens that are actually years glued together like "2023".
        if let Ok(n) = digits.parse::<u32>() {
            return Some(n);
        }
    }
    let base = tok
        .trim_end_matches("st")
        .trim_end_matches("nd")
        .trim_end_matches("rd")
        .trim_end_matches("th");
    if base != tok && base.chars().all(|c| c.is_ascii_digit()) && !base.is_empty() {
        return base.parse().ok();
    }
    word_number(tok)
}

/// True when a directory name *is* a season folder ("Season 1", "S02", "Specials",
/// "2nd Season", "Part 1", "Cour 2", "01", ...), as opposed to a show folder that
/// merely contains the word ("Show Season 1").
pub fn parse_season_dir(name: &str) -> Option<u32> {
    let cleaned = remove_bracket_groups(name);
    let working = normalize_separators(&cleaned);
    let tokens: Vec<String> = working
        .split_whitespace()
        .map(|t| t.to_lowercase().trim_matches(|c: char| !c.is_alphanumeric()).to_string())
        .filter(|t| !t.is_empty())
        .collect();
    let first = tokens.first()?.as_str();
    if first == "specials" || first == "special" {
        return Some(0);
    }
    if first == "season" || first == "series" {
        let second = tokens.get(1)?;
        return season_number_token(second).filter(|n| *n <= 200);
    }
    // Numbered section prefix ahead of a season marker, e.g. "1a. Season 1 (1994-95)",
    // "1b. Season 2 (1995-96)", "2. Series 2". The prefix is a collection ordering
    // label; the number after "Season"/"Series" is the season.
    if tokens.len() >= 3
        && first.len() <= 3
        && first.chars().next().is_some_and(|c| c.is_ascii_digit())
        && first.chars().all(|c| c.is_ascii_alphanumeric())
        && (tokens[1] == "season" || tokens[1] == "series")
    {
        return season_number_token(&tokens[2]).filter(|n| *n <= 200);
    }
    // "1st Season", "2nd Season", "3rd Season", "4th Season"
    if let Some(ord) = first
        .strip_suffix("st")
        .or_else(|| first.strip_suffix("nd"))
        .or_else(|| first.strip_suffix("rd"))
        .or_else(|| first.strip_suffix("th"))
    {
        if !ord.is_empty() && ord.len() <= 2 && ord.chars().all(|c| c.is_ascii_digit()) {
            if tokens.get(1).map(|s| s == "season" || s == "series").unwrap_or(false) {
                return ord.parse().ok();
            }
        }
    }
    // "First Season", "Second Season", ...
    if let Some(n) = word_number(first) {
        if tokens.get(1).map(|s| s == "season" || s == "series").unwrap_or(false) {
            return Some(n);
        }
    }
    // S01 / S1
    if let Some(rest) = first.strip_prefix('s') {
        if !rest.is_empty() && rest.len() <= 2 && rest.chars().all(|c| c.is_ascii_digit()) {
            return rest.parse().ok();
        }
    }
    // Part 1 / Pt 2 / Cour 1 / Course 2 / Arc 3 / Chapter 4 / Volume 1 / Disc 1 / Part Two
    if matches!(
        first,
        "part" | "pt" | "cour" | "course" | "arc" | "chapter" | "volume" | "vol" | "disc" | "disk" | "book"
    ) {
        let second = tokens.get(1)?;
        return season_number_token(second).filter(|n| *n <= 30);
    }
    // A folder that is just a small number: "01", "2" (but not years like "2023" or
    // show titles like "86").
    if tokens.len() == 1 && first.len() <= 2 && first.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(n) = first.parse::<u32>() {
            if (1..=30).contains(&n) {
                return Some(n);
            }
        }
    }
    None
}

/// Looser season guess for arbitrary sub-folders that were already recognized as
/// seasons of their parent ("Show Arc 2", "Part Two", "Season 2", "S2", "02"). Unlike
/// `parse_season_dir` this also accepts a name with extra words around the marker.
pub fn parse_loose_season(name: &str) -> Option<u32> {
    if let Some(n) = parse_season_dir(name) {
        return Some(n);
    }
    let cleaned = remove_bracket_groups(name);
    let working = normalize_separators(&cleaned);
    let tokens: Vec<String> = working
        .split_whitespace()
        .map(|t| t.to_lowercase().trim_matches(|c: char| !c.is_alphanumeric()).to_string())
        .filter(|t| !t.is_empty())
        .collect();
    for (i, tok) in tokens.iter().enumerate() {
        if tok == "specials" || tok == "special" {
            return Some(0);
        }
        if matches!(
            tok.as_str(),
            "part" | "pt" | "cour" | "course" | "arc" | "chapter" | "volume" | "vol" | "disc" | "disk"
                | "season" | "series"
        ) {
            if let Some(next) = tokens.get(i + 1) {
                if let Some(n) = season_number_token(next).filter(|n| *n <= 30) {
                    return Some(n);
                }
            }
        }
        if let Some(rest) = tok.strip_prefix('s') {
            if !rest.is_empty() && rest.len() <= 2 && rest.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(n) = rest.parse::<u32>() {
                    if n <= 30 {
                        return Some(n);
                    }
                }
            }
        }
    }
    None
}

/// Effective season for a file: an explicit `SxxExx`/`NxNN` marker in the file name wins,
/// otherwise the season folder it sits in, otherwise nothing (absolute anime numbering is
/// mapped to seasons later, once a match with episode metadata exists).
pub fn effective_season(parsed: &ParsedName, season_hint: Option<u32>) -> Option<u32> {
    let explicit = if parsed.absolute && parsed.season == Some(1) {
        None
    } else {
        parsed.season
    };
    explicit.or(season_hint)
}

/// Loose title key used for grouping files that sit directly in a library root.
pub fn title_key(title: &str) -> String {
    normalize_title(title)
}

pub fn normalize_title(s: &str) -> String {
    let mut out = String::new();
    let mut last_space = true;
    for c in s.chars().flat_map(|c| c.to_lowercase()) {
        if c.is_alphanumeric() {
            out.push(c);
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_string()
}

fn remove_bracket_groups(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => {
                depth -= 1;
                if depth < 0 {
                    depth = 0;
                    out.push(' ');
                }
            }
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

fn normalize_separators(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '.' | '_' => out.push(' '),
            '–' | '—' => out.push('-'),
            _ => out.push(c),
        }
    }
    collapse_spaces(&out)
}

fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    out.trim().to_string()
}

fn trim_separators(s: &str) -> String {
    s.trim()
        .trim_matches(|c: char| c == '-' || c == '~' || c == '|' || c.is_whitespace())
        .to_string()
}

fn extract_year(s: &str) -> Option<i32> {
    let bytes = s.as_bytes();
    let mut best = None;
    let mut i = 0;
    while i + 3 < bytes.len() {
        if bytes[i].is_ascii_digit()
            && bytes[i + 1].is_ascii_digit()
            && bytes[i + 2].is_ascii_digit()
            && bytes[i + 3].is_ascii_digit()
        {
            let before_ok = i == 0 || !bytes[i - 1].is_ascii_digit();
            let after_ok = i + 4 >= bytes.len() || !bytes[i + 4].is_ascii_digit();
            if before_ok && after_ok {
                if let Ok(y) = s[i..i + 4].parse::<i32>() {
                    if (1900..=2035).contains(&y) {
                        best = Some(y);
                    }
                }
            }
            i += 4;
        } else {
            i += 1;
        }
    }
    best
}

fn is_tag_token(tok: &str) -> bool {
    let lower = tok.to_lowercase();
    let clean = lower.trim_matches(|c: char| !c.is_alphanumeric() && c != '+' && c != '-');
    if clean.is_empty() {
        return false;
    }
    if TAGS.contains(&clean) {
        return true;
    }
    // 1080p, 720p, 2160p ...
    if clean.len() >= 4 && clean.ends_with('p') {
        let num = &clean[..clean.len() - 1];
        if num.chars().all(|c| c.is_ascii_digit()) && (3..=4).contains(&num.len()) {
            return true;
        }
    }
    // 5.1 / 7.1 / 2.0 audio, only when standalone
    if clean.len() == 3
        && clean.chars().next().is_some_and(|c| c.is_ascii_digit())
        && clean.contains('.')
    {
        return true;
    }
    // x264-GROUP, H265-GROUP, DDP5.1, AAC2.0
    for p in VIDEO_TAG_PREFIXES {
        if clean.starts_with(p) && clean.len() > p.len() {
            let rest = &clean[p.len()..];
            if rest
                .chars()
                .all(|c| c.is_ascii_digit() || c == '.' || c == '-' || c.is_ascii_alphabetic())
            {
                // Avoid eating title words like "Web of Lies" or "House".
                if rest.chars().any(|c| c.is_ascii_digit())
                    || clean.contains('-')
                    || rest.chars().all(|c| c.is_ascii_uppercase())
                {
                    return true;
                }
            }
        }
    }
    false
}

fn strip_tags(s: &str, tags: &mut Vec<String>) -> String {
    let toks: Vec<&str> = s.split_whitespace().collect();
    let mut kept = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let tok = toks[i];
        if is_tag_token(tok) {
            let t = tok.trim_matches(|c: char| !c.is_alphanumeric() && c != '+' && c != '-');
            if !t.is_empty() && !tags.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                tags.push(t.to_string());
            }
            // "DDP5 1" / "AAC 2 0" leaves channel fragments behind after dots
            // were turned into spaces. Eat the short digit fragments too.
            let low = t.to_lowercase();
            if is_audio_codec(&low) {
                while i + 1 < toks.len()
                    && toks[i + 1].len() <= 2
                    && toks[i + 1].chars().all(|c| c.is_ascii_digit())
                {
                    i += 1;
                }
            }
        } else {
            kept.push(tok);
        }
        i += 1;
    }
    // Remove a leading dash left behind by stripping.
    let joined = kept.join(" ");
    trim_separators(&joined)
}

fn is_audio_codec(t: &str) -> bool {
    matches!(
        t,
        "aac" | "ac3" | "eac3" | "dd" | "ddp" | "ddp5" | "dts" | "dtshd" | "truehd" | "atmos" | "flac" | "opus" | "mp3"
    )
}

fn clean_title(s: &str) -> String {
    let mut t = s.trim().to_string();
    // Drop a trailing separator or lone dash.
    loop {
        let trimmed = t.trim();
        if trimmed.ends_with('-') || trimmed.ends_with('|') || trimmed.ends_with('~') {
            t = trimmed[..trimmed.len() - 1].trim_end().to_string();
        } else if trimmed.ends_with(" -") {
            t = trimmed[..trimmed.len() - 2].trim_end().to_string();
        } else {
            break;
        }
    }
    // Strip a trailing year if the parser already captured it.
    if let Some(y) = extract_year(&t) {
        let ys = y.to_string();
        let parts: Vec<&str> = t.split_whitespace().collect();
        if parts.len() > 1 && parts.last() == Some(&ys.as_str()) {
            t = parts[..parts.len() - 1].join(" ");
        }
    }
    t.trim_matches(|c: char| c == '-' || c == '|' || c == '~' || c.is_whitespace())
        .to_string()
}

fn clean_hint(s: &str) -> Option<String> {
    let mut t = s.trim().to_string();
    t = t.trim_start_matches(|c: char| {
        c == '-' || c == '.' || c == '_' || c == '|' || c == ':' || c.is_whitespace()
    }).to_string();
    t = t.trim_end_matches(|c: char| c == '-' || c == '.' || c == '_' || c == '|' || c.is_whitespace())
        .to_string();
    if t.is_empty() || t.len() > 120 {
        return None;
    }
    // If the remainder is only tags, ignore it.
    let mut tags = Vec::new();
    let left = strip_tags(&t, &mut tags);
    if left.trim().is_empty() {
        return None;
    }
    Some(t)
}

/// Find an SxxExx marker. Returns (start, end, season, episode, episode_end).
fn find_season_episode(s: &str) -> Option<(usize, usize, Option<u32>, Option<u32>, Option<u32>)> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].eq_ignore_ascii_case(&b's') {
            // Token boundary before s
            if i == 0 || !bytes[i - 1].is_ascii_alphanumeric() {
                if let Some((end, season, episode, ep_end)) = parse_s_token(&s[i..]) {
                    return Some((i, i + end, Some(season), episode, ep_end));
                }
            }
        }
        i += 1;
    }
    None
}

/// Parses "s01e02", "s1e2e3", "s01e02-03", "s01e02v2" at the start of `s`.
fn parse_s_token(s: &str) -> Option<(usize, u32, Option<u32>, Option<u32>)> {
    let lower = s.to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    if chars.is_empty() || chars[0] != 's' {
        return None;
    }
    let mut i = 1;
    let season_start = i;
    while i < chars.len() && chars[i].is_ascii_digit() {
        i += 1;
    }
    if i == season_start || i - season_start > 2 {
        return None;
    }
    let season: u32 = chars[season_start..i].iter().collect::<String>().parse().ok()?;
    // Allow a separator between the season and episode markers: "S01E02",
    // "S01 E02", "S01-E02", "S01 - E02".
    let mut sep = 0;
    while i < chars.len() && (chars[i] == ' ' || chars[i] == '-') {
        i += 1;
        sep += 1;
        if sep > 2 {
            return None;
        }
    }
    if i >= chars.len() || chars[i] != 'e' {
        return None;
    }
    i += 1;
    let ep_start = i;
    while i < chars.len() && chars[i].is_ascii_digit() {
        i += 1;
    }
    if i == ep_start || i - ep_start > 4 {
        return None;
    }
    let episode: u32 = chars[ep_start..i].iter().collect::<String>().parse().ok()?;
    let mut ep_end = None;
    // e03 continuation
    if i < chars.len() && chars[i] == 'e' {
        let save = i;
        i += 1;
        let start2 = i;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        if i > start2 {
            ep_end = chars[start2..i].iter().collect::<String>().parse().ok();
        } else {
            i = save;
        }
    }
    // -03 continuation
    if ep_end.is_none() && i < chars.len() && chars[i] == '-' {
        let save = i;
        i += 1;
        let start2 = i;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        if i > start2 {
            ep_end = chars[start2..i].iter().collect::<String>().parse().ok();
        } else {
            i = save;
        }
    }
    // optional v2
    if i + 1 < chars.len() && chars[i] == 'v' && chars[i + 1].is_ascii_digit() {
        i += 2;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
    }
    Some((i, season, Some(episode), ep_end))
}

fn find_nxm(s: &str) -> Option<(usize, usize, u32, u32)> {
    for (idx, tok) in s.split_whitespace().enumerate() {
        let _ = idx;
        let clean = tok.trim_matches(|c: char| !c.is_alphanumeric() && c != 'x');
        if let Some((a, b)) = clean.split_once('x') {
            if let (Ok(season), Ok(ep)) = (a.parse::<u32>(), b.parse::<u32>()) {
                if season <= 50 && ep <= 2000 && (1..=2).contains(&a.len()) {
                    let start = s.find(tok)?;
                    return Some((start, start + tok.len(), season, ep));
                }
            }
        }
    }
    None
}

fn find_word_episode(s: &str) -> Option<(usize, usize, Option<u32>, u32)> {
    let tokens: Vec<(usize, &str)> = s
        .split_whitespace()
        .scan(0usize, |pos, t| {
            let found = s[*pos..].find(t).map(|off| *pos + off)?;
            *pos = found + t.len();
            Some((found, t))
        })
        .collect();

    let mut season = None;
    let mut i = 0;
    while i < tokens.len() {
        let (start, tok) = tokens[i];
        let low = tok.to_lowercase();
        let low = low.trim_matches(|c: char| !c.is_alphanumeric() && c != ':');
        if low == "season" || low == "series" {
            if let Some((_, next)) = tokens.get(i + 1) {
                let digits: String = next.chars().filter(|c| c.is_ascii_digit()).collect();
                if let Ok(n) = digits.parse::<u32>() {
                    season = Some(n);
                    i += 2;
                    continue;
                }
            }
        }
        if low == "episode" || low == "ep" || low == "e" {
            if let Some((_, next)) = tokens.get(i + 1) {
                let digits: String = next
                    .trim_matches(|c: char| !c.is_ascii_digit() && c != '-')
                    .split('-')
                    .next()
                    .unwrap_or("")
                    .chars()
                    .filter(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(n) = digits.parse::<u32>() {
                    let end = tokens
                        .get(i + 1)
                        .map(|(p, t)| p + t.len())
                        .unwrap_or(start + tok.len());
                    return Some((start, end, season, n));
                }
            }
        }
        i += 1;
    }
    None
}

fn find_season_only(s: &str) -> Option<(usize, usize, u32)> {
    let tokens: Vec<(usize, &str)> = s
        .split_whitespace()
        .scan(0usize, |pos, t| {
            let found = s[*pos..].find(t).map(|off| *pos + off)?;
            *pos = found + t.len();
            Some((found, t))
        })
        .collect();
    for (i, (start, tok)) in tokens.iter().enumerate() {
        let low = tok.to_lowercase();
        let low = low.trim_matches(|c: char| !c.is_alphanumeric());
        if low == "season" || low == "series" {
            if let Some((_, next)) = tokens.get(i + 1) {
                let digits: String = next.chars().filter(|c| c.is_ascii_digit()).collect();
                if let Ok(n) = digits.parse::<u32>() {
                    return Some((*start, *start + tok.len() + 1 + next.len(), n));
                }
            }
        }
        if let Some(rest) = low.strip_prefix('s') {
            if !rest.is_empty() && rest.len() <= 2 && rest.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(n) = rest.parse::<u32>() {
                    return Some((*start, *start + tok.len(), n));
                }
            }
        }
        if let Some(n) = parse_season_range_token(&low) {
            return Some((*start, *start + tok.len(), n));
        }
    }
    None
}

/// "Show - 05" / "Show - 05v2" / "Show - 05 - Title"
fn find_dash_number(s: &str) -> Option<(usize, usize, u32)> {
    let mut search_end = s.len();
    while let Some(rel) = s[..search_end].rfind(" - ") {
        let after = &s[rel + 3..];
        let after_trim = after.trim_start();
        let offset = rel + 3 + (after.len() - after_trim.len());
        let num_str: String = after_trim
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if !num_str.is_empty() && num_str.len() <= 4 {
            let rest = &after_trim[num_str.len()..];
            // Allow v2 suffix and "-" episode ranges.
            let rest_low = rest.to_lowercase();
            let ok_suffix = rest.is_empty()
                || rest_low.starts_with("v")
                || rest_low.starts_with(" -")
                || rest_low.starts_with('-')
                || rest
                    .chars()
                    .next()
                    .map_or(true, |c| c.is_whitespace() || c == '[' || c == '(');
            if ok_suffix {
                if let Ok(n) = num_str.parse::<u32>() {
                    if n <= 2000 && !(1900..=2035).contains(&n) {
                        return Some((rel, offset + num_str.len(), n));
                    }
                }
            }
        }
        if rel == 0 {
            break;
        }
        search_end = rel;
    }
    None
}

fn find_trailing_number(s: &str) -> Option<(usize, u32)> {
    let trimmed = s.trim();
    let last = trimmed.split_whitespace().last()?;
    let digits: String = last.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || digits.len() > 4 {
        return None;
    }
    let n: u32 = digits.parse().ok()?;
    if n > 2000 || (1900..=2035).contains(&n) {
        return None;
    }
    let start = trimmed.len().saturating_sub(last.len());
    // Avoid "1080" (resolution-ish) and single-digit title words.
    let prefix = trimmed[..start].trim();
    if prefix.len() < 2 {
        return None;
    }
    Some((start, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str) -> ParsedName {
        parse_video_name(name)
    }

    #[test]
    fn standard_sxxexx() {
        let r = p("Breaking.Bad.S01E02.1080p.WEB-DL.DDP5.1.x264-GROUP");
        assert_eq!(r.title, "Breaking Bad");
        assert_eq!(r.season, Some(1));
        assert_eq!(r.episode, Some(2));
        assert_eq!(r.year, None);
    }

    #[test]
    fn sxxexx_with_title() {
        let r = p("The Expanse - S02E05 - Home");
        assert_eq!(r.title, "The Expanse");
        assert_eq!(r.season, Some(2));
        assert_eq!(r.episode, Some(5));
        assert_eq!(r.episode_title_hint.as_deref(), Some("Home"));
    }

    #[test]
    fn anime_bracket_group() {
        let r = p("[SubsPlease] Jujutsu Kaisen - 24 (1080p) [ABCD1234]");
        assert_eq!(r.title, "Jujutsu Kaisen");
        assert_eq!(r.season, Some(1));
        assert_eq!(r.episode, Some(24));
        assert!(r.absolute);
    }

    #[test]
    fn anime_with_episode_title() {
        let r = p("[Erai-raws] Spy x Family - 12 - The School Interview [1080p]");
        assert_eq!(r.title, "Spy x Family");
        assert_eq!(r.episode, Some(12));
        assert_eq!(r.episode_title_hint.as_deref(), Some("The School Interview"));
    }

    #[test]
    fn spaced_sxx_exx() {
        let r = p("HIGHLANDER (T.A.S) - S01 E01 - The Last of the MacLeods (1080p - Web-DL)");
        assert_eq!(r.title, "HIGHLANDER");
        assert_eq!(r.season, Some(1));
        assert_eq!(r.episode, Some(1));
        assert_eq!(r.episode_title_hint.as_deref(), Some("The Last of the MacLeods"));

        let r = p("Show - S02-E03 - Title");
        assert_eq!(r.title, "Show");
        assert_eq!(r.season, Some(2));
        assert_eq!(r.episode, Some(3));
    }

    #[test]
    fn nxm_style() {
        let r = p("Stargate.Atlantis.1x02.720p");
        assert_eq!(r.title, "Stargate Atlantis");
        assert_eq!(r.season, Some(1));
        assert_eq!(r.episode, Some(2));
    }

    #[test]
    fn movie_with_year() {
        let r = p("Spirited.Away.2001.1080p.BluRay.x264");
        assert_eq!(r.title, "Spirited Away");
        assert_eq!(r.year, Some(2001));
        assert_eq!(r.episode, None);
    }

    #[test]
    fn movie_with_hyphen() {
        let r = p("Spider-Man.Into.the.Spider-Verse.2018.2160p");
        assert_eq!(r.title, "Spider-Man Into the Spider-Verse");
        assert_eq!(r.year, Some(2018));
    }

    #[test]
    fn folder_with_year() {
        let (t, y, s) = parse_folder_name("Cowboy Bebop (1998) [tvdb-76885]");
        assert_eq!(t, "Cowboy Bebop");
        assert_eq!(y, Some(1998));
        assert_eq!(s, None);
    }

    #[test]
    fn folder_season() {
        assert_eq!(parse_season_folder("Season 2"), Some(2));
        assert_eq!(parse_season_folder("S03"), Some(3));
        assert_eq!(parse_season_folder("Specials"), Some(0));
        assert_eq!(parse_season_folder("Series 4"), Some(4));
        assert_eq!(parse_season_folder("Movies"), None);
    }

    #[test]
    fn folder_show_season_suffix() {
        let (t, _, s) = parse_folder_name("Frieren Season 1");
        assert_eq!(t, "Frieren");
        assert_eq!(s, Some(1));
    }

    #[test]
    fn absolute_no_dash() {
        let r = p("One Piece 1075");
        assert_eq!(r.title, "One Piece");
        assert_eq!(r.episode, Some(1075));
        assert!(r.absolute);
    }

    #[test]
    fn word_episode() {
        let r = p("Show Name Episode 12");
        assert_eq!(r.title, "Show Name");
        assert_eq!(r.episode, Some(12));
    }

    #[test]
    fn season_folder_variants() {
        assert_eq!(parse_season_dir("Season 01 (1080p)"), Some(1));
        assert_eq!(parse_season_dir("2nd Season"), Some(2));
        assert_eq!(parse_season_dir("Second Season"), Some(2));
        assert_eq!(parse_season_dir("Part 1"), Some(1));
        assert_eq!(parse_season_dir("Cour 2 - The End"), Some(2));
        assert_eq!(parse_season_dir("Arc 3"), Some(3));
        assert_eq!(parse_season_dir("01"), Some(1));
        assert_eq!(parse_season_dir("2023"), None);
        assert_eq!(parse_season_dir("Show Season 1"), None);
        assert_eq!(parse_season_dir("1a. Season 1 (1994-95)"), Some(1));
        assert_eq!(parse_season_dir("1b. Season 2 (1995-96)"), Some(2));
        assert_eq!(parse_season_dir("Spirited Away (2001)"), None);
        assert_eq!(parse_loose_season("Show Arc 2"), Some(2));
        assert_eq!(parse_loose_season("Random Folder"), None);
    }
}
