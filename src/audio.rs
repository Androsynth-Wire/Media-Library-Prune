//! Audio-track inspection and removal using `ffprobe` / `ffmpeg`.
//!
//! Cleanup is driven by a list of audio languages to keep (default English):
//!   * tracks whose language tag matches a kept language are kept,
//!   * other recognised languages (and their shorthand codes) are removed,
//!   * tracks with a missing, `und`, unknown or unrecognised/odd language tag are
//!     kept when `keep_unknown` is enabled (default) and removed otherwise,
//!   * files with zero or one audio track are ignored, and
//!   * a file is only rewritten when at least one kept-language track remains and
//!     at least one track would actually be removed (audio is never removed wholesale).
//!
//! The rewritten file is written to a hidden temporary file next to the original,
//! verified (stream count and runtime must match the source), and swapped in only
//! then, so a failed or partial ffmpeg run never damages the source.

use crate::model::*;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Debug)]
pub struct AudioStream {
    /// Absolute stream index in the container (used with `ffmpeg -map 0:<index>`).
    pub index: u32,
    pub language: Option<String>,
    /// Exact encoded payload size when the container exposes it (Matroska
    /// `NUMBER_OF_BYTES`).
    pub bytes: Option<u64>,
    /// Nominal bitrate in bits/s when the container exposes it.
    pub bit_rate: Option<u64>,
    /// Duration of this stream in seconds when the container exposes it.
    pub duration: Option<f64>,
}

impl AudioStream {
    /// Best-effort size of this audio stream in bytes. Exact container metadata is
    /// preferred; otherwise bitrate × duration is used. Returns `None` when there is
    /// not enough information to make a sensible estimate.
    fn estimated_size(&self, fallback_duration: Option<f64>) -> Option<u64> {
        let duration = self.duration.or(fallback_duration)?;
        self.estimated_size_with_bit_rate(self.bit_rate, duration)
    }

    /// Size estimate given an explicit bitrate (used when the container metadata
    /// carries neither an exact payload size nor a bitrate).
    fn estimated_size_with_bit_rate(&self, bit_rate: Option<u64>, duration: f64) -> Option<u64> {
        if let Some(bytes) = self.bytes {
            return Some(bytes);
        }
        let bit_rate = bit_rate?;
        if bit_rate == 0 || !duration.is_finite() || duration <= 0.0 {
            return None;
        }
        Some((bit_rate as f64 * duration / 8.0).round() as u64)
    }
}

/// Estimate an audio stream's bitrate by sampling the first seconds of packets with
/// ffprobe. Used as a fallback for containers (notably ffmpeg-written Matroska) that
/// do not store per-stream size or bitrate metadata. Returns bits per second.
fn sample_stream_bitrate(path: &Path, index: u32) -> Option<u64> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            &index.to_string(),
            "-read_intervals",
            "%+20",
            "-show_entries",
            "packet=size,pts_time",
            "-of",
            "json",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value: Value = serde_json::from_slice(&output.stdout).ok()?;
    let packets = value.get("packets")?.as_array()?;
    let mut total_bytes: u64 = 0;
    let mut min_pts = f64::INFINITY;
    let mut max_pts = f64::NEG_INFINITY;
    for packet in packets {
        let Some(size) = json_u64(packet.get("size")) else {
            continue;
        };
        let pts = json_duration(packet.get("pts_time"));
        total_bytes = total_bytes.saturating_add(size);
        if let Some(pts) = pts {
            min_pts = min_pts.min(pts);
            max_pts = max_pts.max(pts);
        }
    }
    let span = max_pts - min_pts;
    if total_bytes == 0 || !span.is_finite() || span < 0.05 {
        return None;
    }
    let bits_per_second = total_bytes as f64 * 8.0 / span;
    if !bits_per_second.is_finite() || bits_per_second <= 0.0 {
        return None;
    }
    Some(bits_per_second.round() as u64)
}

#[derive(Clone, Debug)]
pub struct ProbedMedia {
    /// Indices of every stream (video, audio, subtitles, attachments, ...).
    pub all_indices: Vec<u32>,
    pub audio: Vec<AudioStream>,
    /// Container-level duration reported by ffprobe, in seconds.
    pub duration: Option<f64>,
    /// Friendly label for the main video stream's codec, e.g. "H.264" or "HEVC".
    pub video_codec: Option<String>,
    /// Distinct audio language labels in stream order, e.g. ["eng", "jpn"].
    pub audio_languages: Vec<String>,
}

/// Human-friendly label for an ffprobe `codec_name` video codec.
pub fn video_codec_label(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "h264" | "avc1" | "avc3" => "H.264".into(),
        "hevc" | "h265" | "hev1" | "hvc1" => "HEVC".into(),
        "av1" | "av01" => "AV1".into(),
        "vp9" | "vp09" => "VP9".into(),
        "vp8" | "vp80" => "VP8".into(),
        "mpeg4" | "mp4v" => "MPEG-4".into(),
        "mpeg2video" => "MPEG-2".into(),
        "mpeg1video" => "MPEG-1".into(),
        "h263" => "H.263".into(),
        "vc1" => "VC-1".into(),
        "wmv1" | "wmv2" | "wmv3" => "WMV".into(),
        "prores" => "ProRes".into(),
        "dnxhd" => "DNxHD".into(),
        "theora" => "Theora".into(),
        "" => "Unknown".into(),
        other => other.to_uppercase(),
    }
}

/// One planned audio cleanup shown in the Cleanup tab.
#[derive(Clone, Debug)]
pub struct AudioOp {
    pub show_id: Id,
    pub show_name: String,
    pub path: PathBuf,
    pub selected: bool,
    /// Canonical language codes to keep (stored so apply uses what was previewed).
    pub keep_languages: Vec<String>,
    /// Whether unknown/untagged tracks were kept when this preview was built.
    pub keep_unknown: bool,
    pub track_labels: Vec<String>,
    pub keep_labels: Vec<String>,
    pub remove_labels: Vec<String>,
    /// Estimated bytes freed by removing the planned tracks, when the stream sizes
    /// can be determined from container metadata.
    pub estimated_savings: Option<u64>,
}

/// Result of planning audio cleanup for a set of shows.
#[derive(Clone, Debug, Default)]
pub struct CleanupPlan {
    pub ops: Vec<AudioOp>,
    pub ignored: Vec<String>,
    pub warnings: Vec<String>,
}

impl CleanupPlan {
    pub fn selectable_count(&self) -> usize {
        self.ops.iter().filter(|o| o.selected).count()
    }

    pub fn selected_ops(&self) -> Vec<AudioOp> {
        self.ops.iter().filter(|o| o.selected).cloned().collect()
    }

    /// Estimated bytes freed by the selected cleanups, plus the number of selected
    /// files whose track sizes could not be estimated.
    pub fn selected_savings(&self) -> (u64, usize) {
        let mut bytes = 0u64;
        let mut unknown = 0usize;
        for op in self.ops.iter().filter(|o| o.selected) {
            match op.estimated_savings {
                Some(b) => bytes = bytes.saturating_add(b),
                None => unknown += 1,
            }
        }
        (bytes, unknown)
    }

    /// Number of planned files that keep each language label, for the "will remain"
    /// summary in the Cleanup tab.
    pub fn kept_summary(&self) -> Vec<(String, usize)> {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for op in &self.ops {
            for label in &op.keep_labels {
                *counts.entry(label.clone()).or_default() += 1;
            }
        }
        let mut out: Vec<(String, usize)> = counts.into_iter().collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out
    }
}

#[derive(Clone, Debug)]
pub enum AudioPlanResult {
    Clean(AudioOp),
    Ignore(String),
}

#[derive(Clone, Debug)]
pub enum CleanOutcome {
    Cleaned {
        removed: Vec<String>,
        kept: Vec<String>,
    },
    Ignored(String),
}

/// Normalise an audio language tag or name to a canonical ISO 639-2 code.
/// Returns `None` for missing, `und` / `unknown` and unrecognised values.
pub fn canonical_language(raw: Option<&str>) -> Option<String> {
    let raw = raw?.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return None;
    }
    // Accept BCP-47 / locale-style tags such as `en-US`, `en_GB`, `zh-Hans` by
    // matching on the primary language subtag.
    let tag = raw
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .trim();
    if tag.is_empty() {
        return None;
    }
    if matches!(
        tag,
        "und" | "unk" | "unknown" | "none" | "n/a" | "na" | "zxx" | "mis" | "mul" | "root" | "default"
    ) {
        return None;
    }
    let by_name = match tag {
        "japanese" | "nihongo" => Some("jpn"),
        "english" => Some("eng"),
        "german" | "deutsch" => Some("deu"),
        "french" | "francais" | "français" => Some("fra"),
        "spanish" | "espanol" | "español" => Some("spa"),
        "italian" | "italiano" => Some("ita"),
        "portuguese" | "portugues" | "português" => Some("por"),
        "russian" | "russkiy" => Some("rus"),
        "korean" | "hangul" => Some("kor"),
        "chinese" | "mandarin" | "cantonese" => Some("zho"),
        "arabic" => Some("ara"),
        "hindi" => Some("hin"),
        "thai" => Some("tha"),
        "vietnamese" => Some("vie"),
        "indonesian" => Some("ind"),
        "malay" => Some("msa"),
        "polish" => Some("pol"),
        "turkish" => Some("tur"),
        "dutch" => Some("nld"),
        "swedish" => Some("swe"),
        "norwegian" => Some("nor"),
        "danish" => Some("dan"),
        "finnish" => Some("fin"),
        "czech" => Some("ces"),
        "hungarian" => Some("hun"),
        "romanian" => Some("ron"),
        "greek" => Some("ell"),
        "hebrew" => Some("heb"),
        "ukrainian" => Some("ukr"),
        "tagalog" | "filipino" => Some("tgl"),
        "bengali" => Some("ben"),
        "tamil" => Some("tam"),
        "telugu" => Some("tel"),
        "persian" | "farsi" => Some("fas"),
        _ => None,
    };
    if let Some(code) = by_name {
        return Some(code.to_string());
    }
    if tag.len() == 2 && tag.chars().all(|c| c.is_ascii_alphabetic()) {
        let code = match tag {
            "ja" => "jpn",
            "en" => "eng",
            "de" => "deu",
            "fr" => "fra",
            "es" => "spa",
            "it" => "ita",
            "pt" => "por",
            "ru" => "rus",
            "ko" => "kor",
            "zh" => "zho",
            "ar" => "ara",
            "hi" => "hin",
            "th" => "tha",
            "vi" => "vie",
            "id" => "ind",
            "ms" => "msa",
            "pl" => "pol",
            "tr" => "tur",
            "nl" => "nld",
            "sv" => "swe",
            "no" | "nb" | "nn" => "nor",
            "da" => "dan",
            "fi" => "fin",
            "cs" => "ces",
            "hu" => "hun",
            "ro" => "ron",
            "el" => "ell",
            "he" => "heb",
            "uk" => "ukr",
            "tl" => "tgl",
            "bn" => "ben",
            "ta" => "tam",
            "te" => "tel",
            "fa" => "fas",
            _ => return None,
        };
        return Some(code.to_string());
    }
    if tag.len() == 3 && tag.chars().all(|c| c.is_ascii_alphabetic()) {
        // Collapse ISO 639-2/B aliases onto the terminology codes.
        let norm = match tag {
            "ger" => "deu",
            "fre" => "fra",
            "chi" => "zho",
            "dut" => "nld",
            "cze" => "ces",
            "gre" => "ell",
            "rum" => "ron",
            "may" => "msa",
            "per" => "fas",
            "alb" => "sqi",
            "arm" => "hye",
            "baq" => "eus",
            "bur" => "mya",
            "geo" => "kat",
            "ice" => "isl",
            "mac" => "mkd",
            "mao" => "mri",
            "scc" => "srp",
            "slo" => "slk",
            "tib" => "bod",
            "wel" => "cym",
            "fil" => "tgl",
            other => other,
        };
        // Only accept real ISO 639-2 codes so odd/private tags (e.g. "xyz")
        // are treated as unknown and kept untouched instead of removed.
        if KNOWN_ISO_639_2.contains(&norm) {
            return Some(norm.to_string());
        }
    }
    None
}

/// ISO 639-2/T language codes recognised by the cleaner. Anything else is
/// considered odd/unknown and left untouched.
const KNOWN_ISO_639_2: &[&str] = &[
    "aar", "abk", "ace", "ach", "ada", "ady", "afh", "afr", "ain", "aka", "akk", "ale", "alt",
    "amh", "ang", "anp", "ara", "arc", "arg", "arn", "arp", "arw", "asm", "ast", "ava", "ave",
    "awa", "aym", "aze", "bak", "bal", "bam", "ban", "bas", "bej", "bel", "bem", "ben", "bho",
    "bik", "bin", "bis", "bla", "bod", "bos", "bra", "bre", "bug", "bul", "byn", "cad", "car",
    "cat", "ceb", "ces", "cha", "chb", "che", "chg", "chk", "chm", "chn", "cho", "chp", "chr",
    "chu", "chv", "chy", "cnr", "cop", "cor", "cos", "crh", "csb", "cym", "dak", "dan", "dar",
    "del", "den", "deu", "dgr", "din", "div", "doi", "dsb", "dua", "dum", "dyu", "dzo", "efi",
    "egy", "eka", "ell", "elx", "eng", "enm", "epo", "est", "eus", "ewe", "ewo", "fan", "fao",
    "fas", "fat", "fij", "fin", "fon", "fra", "frm", "fro", "frr", "frs", "fry", "ful", "fur",
    "gaa", "gay", "gba", "gez", "gil", "gla", "gle", "glg", "glv", "gmh", "goh", "gon", "gor",
    "got", "grb", "grc", "grn", "gsw", "guj", "gwi", "hai", "hat", "hau", "haw", "heb", "her",
    "hil", "hin", "hit", "hmn", "hmo", "hrv", "hsb", "hun", "hup", "hye", "iba", "ibo", "ido",
    "iii", "iku", "ile", "ilo", "ina", "ind", "inh", "ipk", "isl", "ita", "jav", "jbo", "jpn",
    "jpr", "jrb", "kaa", "kab", "kac", "kal", "kam", "kan", "kas", "kat", "kau", "kaw", "kaz",
    "kbd", "kha", "khm", "kho", "kik", "kin", "kir", "kmb", "kok", "kom", "kon", "kor", "kos",
    "kpe", "krc", "krl", "kro", "kru", "kua", "kum", "kur", "kut", "lad", "lah", "lam", "lao",
    "lat", "lav", "lez", "lim", "lin", "lit", "lol", "loz", "ltz", "lua", "lub", "lug", "lui",
    "lun", "luo", "lus", "mad", "mag", "mah", "mai", "mak", "mal", "man", "mar", "mas", "mdf",
    "mdr", "men", "mga", "mic", "min", "mkd", "mlg", "mlt", "mnc", "mni", "mno", "moh", "mon",
    "mos", "mri", "msa", "mus", "mwl", "mwr", "mya", "myv", "nah", "nap", "nau", "nav", "nbl",
    "nde", "ndo", "nds", "nep", "new", "nia", "niu", "nld", "nno", "nob", "nog", "non", "nor",
    "nqo", "nso", "nub", "nwc", "nya", "nym", "nyn", "nyo", "nzi", "oci", "oji", "ori", "orm",
    "osa", "oss", "ota", "pag", "pal", "pam", "pan", "pap", "pau", "peo", "phn", "pli", "pol",
    "pon", "por", "pro", "pus", "que", "raj", "rap", "rar", "roh", "rom", "ron", "run", "rup",
    "rus", "sad", "sag", "sah", "sam", "san", "sas", "sat", "scn", "sco", "sel", "sga", "shn",
    "sid", "sin", "slk", "slv", "sma", "sme", "smj", "smn", "smo", "sms", "sna", "snd", "snk",
    "sog", "som", "son", "sot", "spa", "sqi", "srd", "srn", "srp", "srr", "ssw", "suk", "sun",
    "sus", "sux", "swa", "swe", "syc", "syr", "tah", "tam", "tat", "tel", "tem", "ter", "tet",
    "tgk", "tgl", "tha", "tig", "tir", "tiv", "tkl", "tlh", "tli", "tmh", "tog", "ton", "tpi",
    "tsi", "tsn", "tso", "tuk", "tum", "tur", "twi", "tyv", "udm", "uga", "uig", "ukr", "umb",
    "urd", "uzb", "vai", "ven", "vie", "vol", "vot", "wak", "wal", "war", "was", "wen", "wln",
    "wol", "xal", "xho", "yao", "yap", "yid", "yor", "ypk", "zha", "zho", "znd", "zul", "zun",
];

/// Parse the "languages to keep" setting (e.g. "jpn, eng" or "Japanese") into
/// canonical language codes. Unknown entries are dropped.
pub fn parse_keep_languages(input: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in input.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some(code) = canonical_language(Some(part)) {
            if !out.contains(&code) {
                out.push(code);
            }
        }
    }
    out
}

/// Decide what to do with a probed audio stream list.
/// `Remove(indices)` holds the absolute stream indices of audio tracks to drop.
///
/// Tracks in a kept language are kept; other *recognised* languages are removed.
/// Missing, `und`, unknown and odd/unrecognised tags are kept when `keep_unknown`
/// is true and removed otherwise. At least one kept-language track must remain, so
/// cleanup never strips all audio and files with no track in a kept language are
/// ignored.
pub fn evaluate_audio(
    streams: &[AudioStream],
    keep: &HashSet<String>,
    keep_unknown: bool,
) -> AudioDecision {
    if streams.is_empty() {
        return AudioDecision::Ignore("no audio tracks".into());
    }
    if streams.len() <= 1 {
        return AudioDecision::Ignore("only one audio track".into());
    }
    if keep.is_empty() {
        return AudioDecision::Ignore("no languages configured to keep".into());
    }
    let mut kept_in_keep_list = 0usize;
    let mut kept_unknown = 0usize;
    let mut remove: Vec<u32> = Vec::new();
    for s in streams {
        match canonical_language(s.language.as_deref()) {
            Some(lang) if keep.contains(&lang) => kept_in_keep_list += 1,
            Some(_) => remove.push(s.index),
            // Missing, `und`, unknown or odd/unrecognised language tags.
            None => {
                if keep_unknown {
                    kept_unknown += 1;
                } else {
                    remove.push(s.index);
                }
            }
        }
    }
    if kept_in_keep_list == 0 {
        return AudioDecision::Ignore("no audio track in a language to keep".into());
    }
    if remove.is_empty() {
        return AudioDecision::Ignore(if kept_unknown > 0 {
            "already only kept or unknown audio tracks".into()
        } else {
            "already only kept languages".into()
        });
    }
    // Defensive guard: never remove every audio track.
    if streams.len() - remove.len() == 0 {
        return AudioDecision::Ignore("would leave no audio tracks".into());
    }
    AudioDecision::Remove(remove)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioDecision {
    Remove(Vec<u32>),
    Ignore(String),
}

fn language_label(s: &AudioStream) -> String {
    language_label_str(s.language.as_deref())
}

// ---------------------------------------------------------------------------
// External tools
// ---------------------------------------------------------------------------

static TOOLS_STATUS: OnceLock<Result<(), String>> = OnceLock::new();

/// Check once (and cache) that `ffmpeg` and `ffprobe` can be executed.
pub fn check_tools() -> Result<(), String> {
    TOOLS_STATUS.get_or_init(check_tools_uncached).clone()
}

fn check_tools_uncached() -> Result<(), String> {
    for tool in ["ffmpeg", "ffprobe"] {
        match Command::new(tool)
            .arg("-version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            Ok(s) if s.success() => {}
            Ok(s) => return Err(format!("{tool} exited with {s} when checking its version")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!(
                    "{tool} was not found in PATH; install ffmpeg (it includes ffprobe) to remove audio tracks"
                ))
            }
            Err(e) => return Err(format!("could not run {tool}: {e}")),
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Probing
// ---------------------------------------------------------------------------

struct ProbeCacheEntry {
    len: u64,
    mtime: Option<u128>,
    media: ProbedMedia,
}

static PROBE_CACHE: OnceLock<Mutex<HashMap<PathBuf, ProbeCacheEntry>>> = OnceLock::new();

/// Probe a media file's streams, using a small path-keyed cache that is invalidated
/// whenever the file's size or modification time changes.
pub fn probe(path: &Path) -> Result<ProbedMedia, String> {
    let stamp = file_stamp(path);
    if let (Some((len, mtime)), Some(cache)) = (stamp, PROBE_CACHE.get()) {
        if let Ok(map) = cache.lock() {
            if let Some(e) = map.get(path) {
                if e.len == len && e.mtime == mtime {
                    return Ok(e.media.clone());
                }
            }
        }
    }
    let media = probe_uncached(path)?;
    if let Some((len, mtime)) = stamp {
        let cache = PROBE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(mut map) = cache.lock() {
            map.insert(
                path.to_path_buf(),
                ProbeCacheEntry {
                    len,
                    mtime,
                    media: media.clone(),
                },
            );
        }
    }
    Ok(media)
}

fn tag_value<'a>(stream: &'a Value, key: &str) -> Option<&'a Value> {
    stream
        .get("tags")
        .and_then(|t| t.as_object())
        .and_then(|tags| {
            tags.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v)
        })
}

fn json_u64(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(n) => n.as_u64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| f.round() as u64)
        }),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn json_duration(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    let parsed = match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let s = s.trim();
            if let Ok(seconds) = s.parse::<f64>() {
                Some(seconds)
            } else {
                let parts: Vec<&str> = s.split(':').collect();
                match parts.as_slice() {
                    [h, m, sec] => Some(
                        h.parse::<f64>().ok()? * 3600.0
                            + m.parse::<f64>().ok()? * 60.0
                            + sec.parse::<f64>().ok()?,
                    ),
                    [m, sec] => Some(
                        m.parse::<f64>().ok()? * 60.0 + sec.parse::<f64>().ok()?,
                    ),
                    _ => None,
                }
            }
        }
        _ => None,
    };
    parsed.filter(|d| d.is_finite() && *d >= 0.0)
}

fn probe_uncached(path: &Path) -> Result<ProbedMedia, String> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_entries",
            "format=duration:stream=index,codec_type,codec_name,bit_rate,duration:stream_tags=language,BPS,DURATION,NUMBER_OF_BYTES",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "ffprobe was not found in PATH (install ffmpeg)".to_string()
            } else {
                format!("could not run ffprobe: {e}")
            }
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let last = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("unknown error");
        return Err(format!("ffprobe failed: {}", last.trim()));
    }
    let value: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("could not read ffprobe output: {e}"))?;
    let streams = value
        .get("streams")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "ffprobe reported no streams".to_string())?;
    let mut all_indices = Vec::new();
    let mut audio = Vec::new();
    let mut video_codec: Option<String> = None;
    let mut audio_languages: Vec<String> = Vec::new();
    for s in streams {
        let Some(index) = s.get("index").and_then(|v| v.as_u64()).map(|n| n as u32) else {
            continue;
        };
        all_indices.push(index);
        let kind = s.get("codec_type").and_then(|v| v.as_str()).unwrap_or("");
        if kind == "video" && video_codec.is_none() {
            video_codec = s
                .get("codec_name")
                .and_then(|v| v.as_str())
                .map(video_codec_label);
        }
        if kind == "audio" {
            let language = tag_value(s, "language")
                .and_then(|v| v.as_str())
                .map(|x| x.to_string());
            let label = language_label_str(language.as_deref());
            if !audio_languages.contains(&label) {
                audio_languages.push(label);
            }
            let bytes = json_u64(tag_value(s, "NUMBER_OF_BYTES"));
            let bit_rate = json_u64(s.get("bit_rate"))
                .or_else(|| json_u64(tag_value(s, "BPS")));
            let duration = json_duration(s.get("duration"))
                .or_else(|| json_duration(tag_value(s, "DURATION")));
            audio.push(AudioStream {
                index,
                language,
                bytes,
                bit_rate,
                duration,
            });
        }
    }
    all_indices.sort_unstable();
    audio.sort_by_key(|a| a.index);
    let duration = value
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        })
        .filter(|d| d.is_finite() && *d > 0.0);
    Ok(ProbedMedia {
        all_indices,
        audio,
        duration,
        video_codec,
        audio_languages,
    })
}

fn language_label_str(raw: Option<&str>) -> String {
    canonical_language(raw).unwrap_or_else(|| {
        raw.map(str::trim)
            .filter(|x| !x.is_empty())
            .map(|x| x.to_ascii_lowercase())
            .unwrap_or_else(|| "unknown".into())
    })
}

/// Inspect one video file and produce an `AudioOp` when other-language tracks would
/// be removed. Files that should be ignored return `AudioPlanResult::Ignore(reason)`.
pub fn plan_audio(
    show_id: Id,
    show_name: &str,
    path: &Path,
    keep_codes: &[String],
    keep_unknown: bool,
) -> Result<AudioPlanResult, String> {
    let media = probe(path)?;
    let keep_set: HashSet<String> = keep_codes.iter().cloned().collect();
    match evaluate_audio(&media.audio, &keep_set, keep_unknown) {
        AudioDecision::Ignore(reason) => Ok(AudioPlanResult::Ignore(reason)),
        AudioDecision::Remove(remove) => {
            let remove_set: HashSet<u32> = remove.into_iter().collect();
            let track_labels: Vec<String> = media.audio.iter().map(language_label).collect();
            let keep_labels: Vec<String> = media
                .audio
                .iter()
                .filter(|s| !remove_set.contains(&s.index))
                .map(language_label)
                .collect();
            let remove_labels: Vec<String> = media
                .audio
                .iter()
                .filter(|s| remove_set.contains(&s.index))
                .map(language_label)
                .collect();
            let mut estimated_savings = Some(0u64);
            for stream in media.audio.iter().filter(|s| remove_set.contains(&s.index)) {
                let mut size = stream.estimated_size(media.duration);
                if size.is_none() {
                    // Containers without per-track size/bitrate metadata: sample the
                    // stream's first packets to estimate its average bitrate.
                    if let Some(duration) = stream.duration.or(media.duration) {
                        let sampled = sample_stream_bitrate(path, stream.index);
                        size = stream.estimated_size_with_bit_rate(sampled, duration);
                    }
                }
                match size {
                    Some(bytes) => {
                        estimated_savings = estimated_savings
                            .and_then(|sum| sum.checked_add(bytes));
                    }
                    None => estimated_savings = None,
                }
            }
            Ok(AudioPlanResult::Clean(AudioOp {
                show_id,
                show_name: show_name.to_string(),
                path: path.to_path_buf(),
                selected: true,
                keep_languages: keep_codes.to_vec(),
                keep_unknown,
                track_labels,
                keep_labels,
                remove_labels,
                estimated_savings,
            }))
        }
    }
}

/// Build an audio-cleanup preview for the given shows. This never touches the files.
pub fn build_cleanup_plan(lib: &Library, show_ids: &[Id]) -> CleanupPlan {
    let mut plan = CleanupPlan::default();
    let keep_codes = parse_keep_languages(&lib.settings.audio_keep_languages);
    if keep_codes.is_empty() {
        plan.warnings.push(
            "Choose at least one audio language to keep before building a cleanup preview.".into(),
        );
        return plan;
    }
    if let Err(e) = check_tools() {
        plan.warnings.push(format!("Audio cleanup unavailable: {e}."));
        return plan;
    }
    for show in lib
        .shows
        .iter()
        .filter(|s| show_ids.contains(&s.id) && !s.ignored && !s.missing)
    {
        for f in &show.files {
            if !f.include {
                continue;
            }
            match plan_audio(
                show.id,
                show.display_name(),
                &f.path,
                &keep_codes,
                lib.settings.audio_keep_unknown,
            ) {
                Ok(AudioPlanResult::Clean(op)) => plan.ops.push(op),
                Ok(AudioPlanResult::Ignore(reason)) => plan
                    .ignored
                    .push(format!("{}: {} — {}", show.display_name(), f.rel, reason)),
                Err(e) => plan.ignored.push(format!(
                    "{}: {} — could not inspect audio ({e})",
                    show.display_name(),
                    f.rel
                )),
            }
        }
    }
    plan
}

/// Every ISO 639-2 code the cleaner recognises, for the language picker.
pub fn all_language_codes() -> &'static [&'static str] {
    KNOWN_ISO_639_2
}

/// Human-readable name for common language codes. Falls back to the code in the UI.
pub fn language_display_name(code: &str) -> Option<&'static str> {
    Some(match code {
        "aar" => "Afar",
        "abk" => "Abkhazian",
        "afr" => "Afrikaans",
        "aka" => "Akan",
        "amh" => "Amharic",
        "ara" => "Arabic",
        "arg" => "Aragonese",
        "asm" => "Assamese",
        "ava" => "Avaric",
        "ave" => "Avestan",
        "aym" => "Aymara",
        "aze" => "Azerbaijani",
        "bak" => "Bashkir",
        "bam" => "Bambara",
        "bel" => "Belarusian",
        "ben" => "Bengali",
        "bis" => "Bislama",
        "bod" => "Tibetan",
        "bos" => "Bosnian",
        "bre" => "Breton",
        "bul" => "Bulgarian",
        "cat" => "Catalan",
        "ces" => "Czech",
        "cha" => "Chamorro",
        "che" => "Chechen",
        "chu" => "Church Slavonic",
        "chv" => "Chuvash",
        "cor" => "Cornish",
        "cos" => "Corsican",
        "cre" => "Cree",
        "cym" => "Welsh",
        "dan" => "Danish",
        "deu" => "German",
        "div" => "Divehi",
        "dzo" => "Dzongkha",
        "ell" => "Greek",
        "eng" => "English",
        "epo" => "Esperanto",
        "est" => "Estonian",
        "eus" => "Basque",
        "ewe" => "Ewe",
        "fao" => "Faroese",
        "fas" => "Persian",
        "fij" => "Fijian",
        "fin" => "Finnish",
        "fra" => "French",
        "fry" => "Western Frisian",
        "ful" => "Fulah",
        "gla" => "Scottish Gaelic",
        "gle" => "Irish",
        "glg" => "Galician",
        "glv" => "Manx",
        "grn" => "Guarani",
        "guj" => "Gujarati",
        "hat" => "Haitian",
        "hau" => "Hausa",
        "heb" => "Hebrew",
        "her" => "Herero",
        "hin" => "Hindi",
        "hmo" => "Hiri Motu",
        "hrv" => "Croatian",
        "hun" => "Hungarian",
        "hye" => "Armenian",
        "ibo" => "Igbo",
        "ido" => "Ido",
        "iii" => "Sichuan Yi",
        "iku" => "Inuktitut",
        "ile" => "Interlingue",
        "ina" => "Interlingua",
        "ind" => "Indonesian",
        "ipk" => "Inupiaq",
        "isl" => "Icelandic",
        "ita" => "Italian",
        "jav" => "Javanese",
        "jpn" => "Japanese",
        "kal" => "Kalaallisut",
        "kan" => "Kannada",
        "kas" => "Kashmiri",
        "kat" => "Georgian",
        "kau" => "Kanuri",
        "kaz" => "Kazakh",
        "khm" => "Khmer",
        "kik" => "Kikuyu",
        "kin" => "Kinyarwanda",
        "kir" => "Kyrgyz",
        "kom" => "Komi",
        "kon" => "Kongo",
        "kor" => "Korean",
        "kua" => "Kuanyama",
        "kur" => "Kurdish",
        "lao" => "Lao",
        "lat" => "Latin",
        "lav" => "Latvian",
        "lim" => "Limburgish",
        "lin" => "Lingala",
        "lit" => "Lithuanian",
        "ltz" => "Luxembourgish",
        "lub" => "Luba-Katanga",
        "lug" => "Ganda",
        "mah" => "Marshallese",
        "mal" => "Malayalam",
        "mar" => "Marathi",
        "mkd" => "Macedonian",
        "mlg" => "Malagasy",
        "mlt" => "Maltese",
        "mon" => "Mongolian",
        "mri" => "Maori",
        "msa" => "Malay",
        "mya" => "Burmese",
        "nau" => "Nauru",
        "nav" => "Navajo",
        "nbl" => "South Ndebele",
        "nde" => "North Ndebele",
        "ndo" => "Ndonga",
        "nep" => "Nepali",
        "nld" => "Dutch",
        "nno" => "Norwegian Nynorsk",
        "nob" => "Norwegian Bokmål",
        "nor" => "Norwegian",
        "nya" => "Chichewa",
        "oci" => "Occitan",
        "oji" => "Ojibwa",
        "ori" => "Oriya",
        "orm" => "Oromo",
        "oss" => "Ossetian",
        "pan" => "Punjabi",
        "pli" => "Pali",
        "pol" => "Polish",
        "por" => "Portuguese",
        "pus" => "Pashto",
        "que" => "Quechua",
        "roh" => "Romansh",
        "ron" => "Romanian",
        "run" => "Rundi",
        "rus" => "Russian",
        "sag" => "Sango",
        "san" => "Sanskrit",
        "sin" => "Sinhala",
        "slk" => "Slovak",
        "slv" => "Slovenian",
        "sme" => "Northern Sami",
        "smo" => "Samoan",
        "sna" => "Shona",
        "snd" => "Sindhi",
        "som" => "Somali",
        "sot" => "Southern Sotho",
        "spa" => "Spanish",
        "sqi" => "Albanian",
        "srd" => "Sardinian",
        "srp" => "Serbian",
        "ssw" => "Swati",
        "sun" => "Sundanese",
        "swa" => "Swahili",
        "swe" => "Swedish",
        "tah" => "Tahitian",
        "tam" => "Tamil",
        "tat" => "Tatar",
        "tel" => "Telugu",
        "tgk" => "Tajik",
        "tgl" => "Tagalog",
        "tha" => "Thai",
        "tir" => "Tigrinya",
        "ton" => "Tonga",
        "tsn" => "Tswana",
        "tso" => "Tsonga",
        "tuk" => "Turkmen",
        "tur" => "Turkish",
        "twi" => "Twi",
        "uig" => "Uyghur",
        "ukr" => "Ukrainian",
        "urd" => "Urdu",
        "uzb" => "Uzbek",
        "ven" => "Venda",
        "vie" => "Vietnamese",
        "vol" => "Volapük",
        "wln" => "Walloon",
        "wol" => "Wolof",
        "xho" => "Xhosa",
        "yid" => "Yiddish",
        "yor" => "Yoruba",
        "zha" => "Zhuang",
        "zho" => "Chinese",
        "zul" => "Zulu",
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Cleaning
// ---------------------------------------------------------------------------

/// Remove the non-kept audio tracks from one video in place (stream copy).
/// Re-probes the file right before acting so a file changed since the preview is
/// never trimmed based on stale stream indices.
pub fn clean_file(
    path: &Path,
    keep_codes: &[String],
    keep_unknown: bool,
) -> Result<CleanOutcome, String> {
    let media = probe(path)?;
    let keep_set: HashSet<String> = keep_codes.iter().cloned().collect();
    let remove_indices = match evaluate_audio(&media.audio, &keep_set, keep_unknown) {
        AudioDecision::Ignore(reason) => return Ok(CleanOutcome::Ignored(reason)),
        AudioDecision::Remove(v) => v,
    };
    let remove_set: HashSet<u32> = remove_indices.iter().copied().collect();
    let kept_labels: Vec<String> = media
        .audio
        .iter()
        .filter(|s| !remove_set.contains(&s.index))
        .map(language_label)
        .collect();
    let removed_labels: Vec<String> = media
        .audio
        .iter()
        .filter(|s| remove_set.contains(&s.index))
        .map(language_label)
        .collect();
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "video".into());
    let ext = path
        .extension()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let pid = std::process::id();
    // Keep the real extension last so ffmpeg can infer the output container.
    let tmp = if ext.is_empty() {
        parent.join(format!(".{stem}.kurator-tmp-{pid}"))
    } else {
        parent.join(format!(".{stem}.kurator-tmp-{pid}.{ext}"))
    };
    let _ = std::fs::remove_file(&tmp);

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
        .arg(path);
    for idx in &media.all_indices {
        if !remove_set.contains(idx) {
            cmd.arg("-map").arg(format!("0:{idx}"));
        }
    }
    cmd.args(["-c", "copy", "-map_metadata", "0", "-map_chapters", "0"])
        .arg(&tmp)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let output = cmd.output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "ffmpeg was not found in PATH (install ffmpeg)".to_string()
        } else {
            format!("could not run ffmpeg: {e}")
        }
    })?;
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !output.status.success() {
        let _ = std::fs::remove_file(&tmp);
        let msg = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("unknown ffmpeg error");
        return Err(format!("ffmpeg failed: {}", msg.trim()));
    }
    let tmp_ok = std::fs::metadata(&tmp).map(|m| m.len() > 0).unwrap_or(false);
    if !tmp_ok {
        let _ = std::fs::remove_file(&tmp);
        return Err("ffmpeg produced an empty output file".into());
    }
    // ffmpeg can exit successfully even when a damaged/truncated source makes the
    // demuxer stop early. Verify the remuxed file before replacing the original so
    // a partial stream copy can never overwrite a complete episode.
    if let Err(reason) = validate_clean_output(&media, &remove_set, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        let hint = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim();
        return Err(if hint.is_empty() {
            reason
        } else {
            format!("{reason} (ffmpeg: {hint})")
        });
    }
    // Preserve the original file permissions when possible.
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    if let Err(e) = replace_file(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("could not replace {}: {e}", path.display()));
    }

    Ok(CleanOutcome::Cleaned {
        removed: removed_labels,
        kept: kept_labels,
    })
}

/// Verify that a remuxed temporary file contains the expected streams and roughly
/// the same runtime as the source. Returns `Err` with a user-readable reason when
/// the output looks incomplete (for example after ffmpeg silently stopped at a
/// damaged section of the source).
fn validate_clean_output(
    input: &ProbedMedia,
    removed: &HashSet<u32>,
    output_path: &Path,
) -> Result<(), String> {
    let out = probe_uncached(output_path).map_err(|e| {
        format!("Could not verify the remuxed file ({e}); the original was left untouched")
    })?;
    let expected_streams = input.all_indices.len().saturating_sub(removed.len());
    if out.all_indices.len() != expected_streams {
        return Err(format!(
            "The remuxed file has {} stream(s) instead of {expected_streams}; the original was left untouched",
            out.all_indices.len()
        ));
    }
    let expected_audio = input
        .audio
        .iter()
        .filter(|a| !removed.contains(&a.index))
        .count();
    if out.audio.len() != expected_audio {
        return Err(format!(
            "The remuxed file has {} audio track(s) instead of {expected_audio}; the original was left untouched",
            out.audio.len()
        ));
    }
    let (Some(in_dur), Some(out_dur)) = (input.duration, out.duration) else {
        return Err(
            "Could not verify the remuxed file's duration; the original was left untouched".into(),
        );
    };
    let tolerance = (in_dur * 0.001).max(1.0);
    if out_dur + tolerance < in_dur {
        return Err(format!(
            "The source appears damaged or incomplete: only {out_dur:.1}s of {in_dur:.1}s could be remuxed, so the original was left untouched"
        ));
    }
    if out_dur > in_dur + tolerance {
        return Err(format!(
            "The remuxed file is unexpectedly long ({out_dur:.1}s vs source {in_dur:.1}s); the original was left untouched"
        ));
    }
    Ok(())
}

/// Swap `tmp` into place over `dst`. On Unix the rename replaces atomically; on
/// platforms where renaming over an existing file fails, the original is moved
/// aside first and restored if the swap fails.
fn replace_file(tmp: &Path, dst: &Path) -> std::io::Result<()> {
    match std::fs::rename(tmp, dst) {
        Ok(()) => Ok(()),
        Err(first) => {
            let parent = dst.parent().unwrap_or_else(|| Path::new("."));
            let pid = std::process::id();
            let mut bak = parent.join(format!(".kurator-audio-bak-{pid}"));
            let mut n = 0u32;
            while bak.exists() {
                n += 1;
                bak = parent.join(format!(".kurator-audio-bak-{pid}-{n}"));
            }
            std::fs::rename(dst, &bak).map_err(|_| first)?;
            match std::fs::rename(tmp, dst) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&bak);
                    Ok(())
                }
                Err(e) => {
                    let _ = std::fs::rename(&bak, dst);
                    Err(e)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(index: u32, lang: Option<&str>) -> AudioStream {
        AudioStream {
            index,
            language: lang.map(|s| s.to_string()),
            bytes: None,
            bit_rate: None,
            duration: None,
        }
    }

    fn keep(codes: &[&str]) -> HashSet<String> {
        codes.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn canonical_languages_and_unknowns() {
        assert_eq!(canonical_language(Some("jpn")).as_deref(), Some("jpn"));
        assert_eq!(canonical_language(Some("JA")).as_deref(), Some("jpn"));
        assert_eq!(canonical_language(Some("Japanese")).as_deref(), Some("jpn"));
        assert_eq!(canonical_language(Some("eng")).as_deref(), Some("eng"));
        assert_eq!(canonical_language(Some("en")).as_deref(), Some("eng"));
        assert_eq!(canonical_language(Some("English")).as_deref(), Some("eng"));
        assert_eq!(canonical_language(Some("en-US")).as_deref(), Some("eng"));
        assert_eq!(canonical_language(Some("eng_GB")).as_deref(), Some("eng"));
        assert_eq!(canonical_language(Some("ja-JP")).as_deref(), Some("jpn"));
        assert_eq!(canonical_language(Some("ger")).as_deref(), Some("deu"));
        assert_eq!(canonical_language(Some("de")).as_deref(), Some("deu"));
        assert_eq!(canonical_language(Some("cat")).as_deref(), Some("cat"));
        assert_eq!(canonical_language(None), None);
        assert_eq!(canonical_language(Some("")), None);
        assert_eq!(canonical_language(Some("und")), None);
        assert_eq!(canonical_language(Some("unknown")), None);
        assert_eq!(canonical_language(Some("klingon")), None);
        // Odd/unrecognised 3-letter tags are not treated as real languages.
        assert_eq!(canonical_language(Some("xyz")), None);
        assert_eq!(canonical_language(Some("qaa")), None);
    }

    #[test]
    fn parses_keep_setting() {
        assert_eq!(parse_keep_languages("eng"), vec!["eng"]);
        assert_eq!(parse_keep_languages("jpn"), vec!["jpn"]);
        assert_eq!(
            parse_keep_languages(" eng, en ; English, jpn "),
            vec!["eng", "jpn"]
        );
        assert_eq!(parse_keep_languages(" jpn, eng ; Japanese "), vec!["jpn", "eng"]);
        assert!(parse_keep_languages("  ").is_empty());
        assert!(parse_keep_languages("klingon").is_empty());
    }

    #[test]
    fn legacy_settings_still_load() {
        // Old saves have no audio_keep_unknown and may carry the removed
        // remove_other_audio flag; they must deserialize with safe defaults.
        let mut v = serde_json::to_value(Settings::default()).unwrap();
        let obj = v.as_object_mut().unwrap();
        obj.remove("audio_keep_unknown");
        obj.remove("audio_keep_languages");
        obj.insert("remove_other_audio".into(), serde_json::json!(true));
        obj.insert("audio_keep_languages".into(), serde_json::json!("jpn"));
        let s: Settings = serde_json::from_value(v).unwrap();
        assert_eq!(s.audio_keep_languages, "jpn");
        assert!(s.audio_keep_unknown);

        let mut v2 = serde_json::to_value(Settings::default()).unwrap();
        let obj2 = v2.as_object_mut().unwrap();
        obj2.remove("audio_keep_unknown");
        obj2.remove("audio_keep_languages");
        let s2: Settings = serde_json::from_value(v2).unwrap();
        assert_eq!(s2.audio_keep_languages, "eng");
        assert!(s2.audio_keep_unknown);
    }

    #[test]
    fn ignores_single_track_files() {
        let k = keep(&["eng"]);
        assert!(matches!(
            evaluate_audio(&[stream(1, Some("eng"))], &k, true),
            AudioDecision::Ignore(_)
        ));
        assert!(matches!(
            evaluate_audio(&[], &k, true),
            AudioDecision::Ignore(_)
        ));
    }

    #[test]
    fn removes_unknown_tracks_when_keep_unknown_is_disabled() {
        let k = keep(&["eng"]);
        assert_eq!(
            evaluate_audio(
                &[
                    stream(1, Some("eng")),
                    stream(2, Some("und")),
                    stream(3, None),
                    stream(4, Some("xyz")),
                    stream(5, Some("jpn")),
                ],
                &k,
                false
            ),
            AudioDecision::Remove(vec![2, 3, 4, 5])
        );
        // Kept-language track remains, so removing the unknown track is allowed.
        assert_eq!(
            evaluate_audio(&[stream(1, Some("eng")), stream(2, Some("und"))], &k, false),
            AudioDecision::Remove(vec![2])
        );
        // No kept-language track -> still ignored, never strips all audio.
        assert!(matches!(
            evaluate_audio(
                &[stream(1, Some("und")), stream(2, Some("jpn"))],
                &k,
                false
            ),
            AudioDecision::Ignore(_)
        ));
    }

    #[test]
    fn keeps_english_variants_and_removes_other_languages() {
        let k = keep(&["eng"]);
        // en / eng / English all match the kept `eng` code; jpn/fra are removed.
        assert_eq!(
            evaluate_audio(
                &[
                    stream(1, Some("en-US")),
                    stream(2, Some("jpn")),
                    stream(3, Some("English")),
                    stream(4, Some("fr")),
                ],
                &k,
                true
            ),
            AudioDecision::Remove(vec![2, 4])
        );
        // Removing the other track may leave a single kept track; that is fine.
        assert_eq!(
            evaluate_audio(&[stream(1, Some("eng")), stream(2, Some("jpn"))], &k, true),
            AudioDecision::Remove(vec![2])
        );
        // Japanese keep list removes English instead.
        let jp = keep(&["jpn"]);
        assert_eq!(
            evaluate_audio(&[stream(1, Some("en")), stream(2, Some("jpn"))], &jp, true),
            AudioDecision::Remove(vec![1])
        );
    }

    #[test]
    fn keeps_unknown_and_odd_tracks_untouched() {
        let k = keep(&["eng"]);
        // Missing, und, unknown, unlisted odd tags/names and unrecognised 3-letter
        // tags are kept, while recognised non-kept languages are still removed.
        assert_eq!(
            evaluate_audio(
                &[
                    stream(1, Some("eng")),
                    stream(2, Some("und")),
                    stream(3, Some("jpn")),
                    stream(4, None),
                    stream(5, Some("xyz")),
                    stream(6, Some("fr")),
                ],
                &k,
                true
            ),
            AudioDecision::Remove(vec![3, 6])
        );
        // Nothing to remove when only kept + unknown/odd tracks exist.
        assert!(matches!(
            evaluate_audio(
                &[
                    stream(1, Some("eng")),
                    stream(2, Some("und")),
                    stream(3, None),
                    stream(4, Some("xyz")),
                ],
                &k,
                true
            ),
            AudioDecision::Ignore(_)
        ));
    }

    #[test]
    fn never_removes_all_audio_and_ignores_without_kept_language() {
        let k = keep(&["eng"]);
        // No kept-language track -> ignore even when unknown tracks would remain.
        assert!(matches!(
            evaluate_audio(
                &[
                    stream(1, Some("jpn")),
                    stream(2, Some("fra")),
                    stream(3, Some("und")),
                ],
                &k,
                true
            ),
            AudioDecision::Ignore(_)
        ));
        // Already only kept languages -> ignore.
        assert!(matches!(
            evaluate_audio(&[stream(1, Some("eng")), stream(2, Some("eng"))], &k, true),
            AudioDecision::Ignore(_)
        ));
        // Empty keep list -> ignore.
        assert!(matches!(
            evaluate_audio(&[stream(1, Some("eng")), stream(2, Some("jpn"))], &HashSet::new(), true),
            AudioDecision::Ignore(_)
        ));
    }

    #[test]
    fn cleans_real_media_when_ffmpeg_is_available() {
        if check_tools().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("kurator_audio_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bilingual = dir.join("dual.mkv");
        let bilingual_mp4 = dir.join("dual.mp4");
        let single = dir.join("single.mkv");
        let unknown = dir.join("unknown.mkv");
        let three = dir.join("three.mkv");
        let make = |out: &Path, langs: &[&str]| {
            let mut cmd = Command::new("ffmpeg");
            cmd.args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=32x24:r=10:d=0.3",
            ]);
            for i in 0..langs.len() {
                cmd.arg("-f")
                    .arg("lavfi")
                    .arg("-i")
                    .arg(format!("sine=f={}:d=0.3", 440 + i * 110));
            }
            cmd.args(["-map", "0:v"]);
            for i in 0..langs.len() {
                cmd.arg("-map").arg(format!("{}:a", i + 1));
            }
            cmd.args(["-c:v", "mpeg4", "-c:a", "aac"]);
            for (i, lang) in langs.iter().enumerate() {
                cmd.arg(format!("-metadata:s:a:{i}"))
                    .arg(format!("language={lang}"));
            }
            cmd.arg(out);
            let status = cmd.status().expect("run ffmpeg");
            assert!(status.success(), "could not generate test media");
        };
        make(&bilingual, &["eng", "jpn"]);
        make(&bilingual_mp4, &["eng", "jpn"]);
        make(&single, &["jpn"]);
        make(&unknown, &["eng", "und"]);
        make(&three, &["eng", "jpn", "und"]);

        // Default keep list is English, and unknown tracks are kept by default.
        assert_eq!(Settings::default().audio_keep_languages, "eng");
        assert!(Settings::default().audio_keep_unknown);
        let codes = parse_keep_languages("eng");
        let probed = probe(&bilingual).unwrap();
        assert_eq!(probed.audio.len(), 2);
        match plan_audio(1, "Test", &bilingual, &codes, true).unwrap() {
            AudioPlanResult::Clean(op) => {
                assert_eq!(op.track_labels, vec!["eng", "jpn"]);
                assert_eq!(op.keep_labels, vec!["eng"]);
                assert_eq!(op.remove_labels, vec!["jpn"]);
                // The probe must request the container's track size metadata so the
                // Cleanup tab can show a real space-saving estimate.
                assert!(
                    matches!(op.estimated_savings, Some(bytes) if bytes > 0),
                    "expected a positive savings estimate, got {:?}",
                    op.estimated_savings
                );
            }
            other => panic!("expected Clean, got {other:?}"),
        }
        // Single-track files are ignored.
        assert!(matches!(
            plan_audio(1, "Test", &single, &codes, true).unwrap(),
            AudioPlanResult::Ignore(_)
        ));
        // eng + und has nothing to remove: unknown/und is kept untouched.
        assert!(matches!(
            plan_audio(1, "Test", &unknown, &codes, true).unwrap(),
            AudioPlanResult::Ignore(_)
        ));
        // Three tracks: jpn is removed, eng and und stay.
        match plan_audio(1, "Test", &three, &codes, true).unwrap() {
            AudioPlanResult::Clean(op) => {
                assert_eq!(op.track_labels, vec!["eng", "jpn", "unknown"]);
                assert_eq!(op.keep_labels, vec!["eng", "unknown"]);
                assert_eq!(op.remove_labels, vec!["jpn"]);
                assert!(matches!(op.estimated_savings, Some(bytes) if bytes > 0));
            }
            other => panic!("expected Clean, got {other:?}"),
        }
        // With unknown tracks disabled, jpn and und are both planned for removal.
        match plan_audio(1, "Test", &three, &codes, false).unwrap() {
            AudioPlanResult::Clean(op) => {
                assert!(!op.keep_unknown);
                assert_eq!(op.keep_labels, vec!["eng"]);
                assert_eq!(op.remove_labels, vec!["jpn", "unknown"]);
            }
            other => panic!("expected Clean, got {other:?}"),
        }

        match clean_file(&bilingual, &codes, true).unwrap() {
            CleanOutcome::Cleaned { removed, kept } => {
                assert_eq!(removed, vec!["jpn"]);
                assert_eq!(kept, vec!["eng"]);
            }
            other => panic!("expected Cleaned, got {other:?}"),
        }
        let after = probe(&bilingual).unwrap();
        assert_eq!(after.audio.len(), 1);
        assert_eq!(after.audio[0].language.as_deref(), Some("eng"));
        assert!(after.all_indices.len() >= 2, "video stream must be kept");

        // A second run finds nothing left to do.
        assert!(matches!(
            clean_file(&bilingual, &codes, true).unwrap(),
            CleanOutcome::Ignored(_)
        ));

        // The same cleanup works for MP4 containers.
        assert!(matches!(
            clean_file(&bilingual_mp4, &codes, true).unwrap(),
            CleanOutcome::Cleaned { .. }
        ));
        let after_mp4 = probe(&bilingual_mp4).unwrap();
        assert_eq!(after_mp4.audio.len(), 1);
        assert_eq!(after_mp4.audio[0].language.as_deref(), Some("eng"));
        assert!(after_mp4.all_indices.len() >= 2, "video stream must be kept in MP4 too");

        // Unknown/und tracks survive a real cleanup.
        match clean_file(&three, &codes, true).unwrap() {
            CleanOutcome::Cleaned { removed, kept } => {
                assert_eq!(removed, vec!["jpn"]);
                assert_eq!(kept, vec!["eng", "unknown"]);
            }
            other => panic!("expected Cleaned, got {other:?}"),
        }
        let after_three = probe(&three).unwrap();
        assert_eq!(after_three.audio.len(), 2);
        assert!(after_three
            .audio
            .iter()
            .any(|a| a.language.as_deref() == Some("eng")));
        // No temporary files are left behind.
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            assert!(!name.contains("kurator-tmp"), "leftover temp file: {name}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_truncated_remux_when_source_is_damaged() {
        if check_tools().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "kurator_audio_corrupt_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let full = dir.join("full.mkv");
        let cut = dir.join("cut.mkv");
        let status = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=160x120:r=25:d=8",
                "-f",
                "lavfi",
                "-i",
                "sine=f=440:d=8",
                "-f",
                "lavfi",
                "-i",
                "sine=f=660:d=8",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "2:a",
                "-c:v",
                "mpeg4",
                "-c:a",
                "aac",
                "-metadata:s:a:0",
                "language=eng",
                "-metadata:s:a:1",
                "language=jpn",
            ])
            .arg(&full)
            .status()
            .expect("run ffmpeg");
        assert!(status.success(), "could not generate test media");

        // Keep the header (which still advertises the full 8s duration) but drop
        // the tail. ffmpeg can remux the readable part and exit 0 with a much
        // shorter output; Kurator must detect that and leave the file untouched.
        let bytes = std::fs::read(&full).unwrap();
        std::fs::write(&cut, &bytes[..bytes.len() / 2]).unwrap();
        let before = std::fs::read(&cut).unwrap();
        let err = clean_file(&cut, &parse_keep_languages("eng"), true).unwrap_err();
        assert!(
            err.contains("damaged") || err.contains("left untouched"),
            "unexpected error: {err}"
        );
        let after = std::fs::read(&cut).unwrap();
        assert_eq!(before, after, "truncated source must not be replaced");
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            assert!(!name.contains("kurator-tmp"), "leftover temp file: {name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn estimates_stream_size_from_metadata_or_bitrate() {
        // Exact Matroska payload size wins when present.
        let exact = AudioStream {
            index: 1,
            language: Some("jpn".into()),
            bytes: Some(41_455_714),
            bit_rate: Some(233_565),
            duration: Some(1420.0),
        };
        assert_eq!(exact.estimated_size(Some(1460.0)), Some(41_455_714));

        // Otherwise bitrate x stream duration.
        let from_bitrate = AudioStream {
            index: 2,
            language: Some("jpn".into()),
            bytes: None,
            bit_rate: Some(160_000),
            duration: Some(600.0),
        };
        assert_eq!(from_bitrate.estimated_size(Some(999.0)), Some(12_000_000));

        // Missing stream duration falls back to the container duration.
        let from_container = AudioStream {
            index: 3,
            language: Some("jpn".into()),
            bytes: None,
            bit_rate: Some(80_000),
            duration: None,
        };
        assert_eq!(from_container.estimated_size(Some(100.0)), Some(1_000_000));

        // No usable metadata -> no estimate rather than a misleading zero.
        let unknown = AudioStream {
            index: 4,
            language: Some("jpn".into()),
            bytes: None,
            bit_rate: Some(0),
            duration: Some(100.0),
        };
        assert_eq!(unknown.estimated_size(Some(100.0)), None);
        assert_eq!(unknown.estimated_size(None), None);
    }

    #[test]
    fn selected_savings_sums_only_selected_and_counts_unknowns() {
        let op = |selected: bool, estimated_savings: Option<u64>| AudioOp {
            show_id: 1,
            show_name: "Show".into(),
            path: PathBuf::from("ep.mkv"),
            selected,
            keep_languages: vec!["eng".into()],
            keep_unknown: true,
            track_labels: vec!["eng".into(), "jpn".into()],
            keep_labels: vec!["eng".into()],
            remove_labels: vec!["jpn".into()],
            estimated_savings,
        };
        let plan = CleanupPlan {
            ops: vec![
                op(true, Some(26_000_000)),
                op(true, Some(5_000_000)),
                op(false, Some(99_000_000)),
                op(true, None),
            ],
            ..Default::default()
        };
        assert_eq!(plan.selected_savings(), (31_000_000, 1));

        let none_selected = CleanupPlan {
            ops: vec![op(false, Some(1)), op(false, None)],
            ..Default::default()
        };
        assert_eq!(none_selected.selected_savings(), (0, 0));
    }
}
