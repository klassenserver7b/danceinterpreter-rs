//! Lyrics source parsing and resolution: Lyricsfile 1.0 YAML documents,
//! `.lrc` files, USLT classification and the unified source ordering.
//!
//! Everything except the sidecar filesystem discovery is a pure function of
//! its inputs so the parsing and classification rules are unit-testable
//! without any UI or network.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_yaml_ng::Value;

use crate::dataloading::songinfo::{
    Lyrics, SynchronizedLyricsType, TimestampFormat, Word, WordSynchronizedLine,
};

/// Maximum accepted Lyricsfile YAML size (1 MiB, SEC-001).
pub const MAX_LYRICSFILE_SIZE: usize = 1024 * 1024;

/// USLT `description` marker for an embedded Lyricsfile 1.0 document.
pub const USLT_LYRICSFILE_MARKER: &str = "LYRICSFILE";

/// Minimum fraction of non-empty lines that must carry a leading timestamp
/// tag for a text to classify as LRC (VAL-002).
pub const LRC_MAJORITY_THRESHOLD: f64 = 0.5;

/// Minimum number of timestamp-tagged lines for LRC classification.
pub const LRC_MIN_TAGGED_LINES: usize = 2;

/// Origin marker stored in `Lyrics::description` for parsed Lyricsfile
/// sources.
const LYRICSFILE_ORIGIN: &str = "lyricsfile";

/// Origin marker stored in `Lyrics::description` for parsed `.lrc` sidecars.
const LRC_ORIGIN: &str = "lrc";

#[derive(Debug, Deserialize)]
struct RawDocument {
    version: Option<String>,
    #[serde(default)]
    metadata: Option<RawMetadata>,
    #[serde(default)]
    lines: Option<Vec<RawLine>>,
    #[serde(default)]
    plain: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawMetadata {
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    instrumental: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct RawLine {
    text: String,
    start_ms: u32,
    #[serde(default)]
    end_ms: Option<u32>,
    #[serde(default)]
    words: Vec<RawWord>,
}

#[derive(Debug, Deserialize)]
struct RawWord {
    text: String,
    start_ms: u32,
    #[serde(default)]
    end_ms: Option<u32>,
}

/// True when the YAML value tree contains a custom (non-standard) tag.
fn contains_custom_tag(value: &Value) -> bool {
    match value {
        Value::Tagged(_) => true,
        Value::Sequence(sequence) => sequence.iter().any(contains_custom_tag),
        Value::Mapping(mapping) => mapping
            .iter()
            .any(|(key, val)| contains_custom_tag(key) || contains_custom_tag(val)),
        _ => false,
    }
}

/// Parses a single-document YAML value with the SEC-001 safety limits:
/// size cap, BOM/CRLF tolerance, single document, duplicate keys rejected
/// (by `serde_yaml_ng::Mapping`), custom tags rejected.
fn parse_yaml_value(input: &str) -> Result<Value, String> {
    if input.len() > MAX_LYRICSFILE_SIZE {
        return Err(format!(
            "document exceeds {MAX_LYRICSFILE_SIZE} bytes limit"
        ));
    }

    let input = input.strip_prefix('\u{feff}').unwrap_or(input);

    let mut documents = serde_yaml_ng::Deserializer::from_str(input);
    let Some(first) = documents.next() else {
        return Err("empty YAML document".to_owned());
    };
    let value = Value::deserialize(first).map_err(|err| err.to_string())?;

    if documents.next().is_some() {
        return Err("multiple YAML documents are not allowed".to_owned());
    }
    if contains_custom_tag(&value) {
        return Err("custom YAML tags are not allowed".to_owned());
    }

    Ok(value)
}

/// Parses a Lyricsfile 1.0 YAML document.
///
/// Returns `Ok(Some(lyrics))` for a usable document, `Ok(None)` for a valid
/// document without lyrics (instrumental or no `lines`/`plain`) and `Err`
/// when the document must be rejected (wrong version, malformed YAML,
/// duplicate keys, custom tags, oversize).
pub fn parse_lyricsfile(input: &str) -> Result<Option<Lyrics>, String> {
    let value = parse_yaml_value(input)?;
    let raw: RawDocument = serde_yaml_ng::from_value(value).map_err(|err| err.to_string())?;

    if raw.version.as_deref() != Some("1.0") {
        return Err(format!(
            "unsupported Lyricsfile version {:?}",
            raw.version.unwrap_or_default()
        ));
    }

    let RawDocument {
        version: _,
        metadata,
        lines,
        plain,
    } = raw;

    let language = metadata
        .as_ref()
        .and_then(|metadata| metadata.language.clone())
        .unwrap_or_default();

    if metadata
        .as_ref()
        .and_then(|metadata| metadata.instrumental)
        .unwrap_or(false)
    {
        return Ok(None);
    }

    let lines = lines.filter(|lines| !lines.is_empty());

    if let Some(lines) = lines {
        let word_synced = lines.iter().any(|line| !line.words.is_empty());

        if word_synced {
            let mut mapped: Vec<WordSynchronizedLine> = lines
                .into_iter()
                .map(|line| WordSynchronizedLine {
                    text: line.text,
                    start_ms: line.start_ms,
                    end_ms: line.end_ms,
                    words: line
                        .words
                        .into_iter()
                        .map(|word| Word {
                            text: word.text,
                            start_ms: word.start_ms,
                            end_ms: word.end_ms,
                        })
                        .collect(),
                })
                .collect();

            // Stable sorts keep document order for equal timestamps
            // (VAL-003).
            mapped.sort_by_key(|line| line.start_ms);
            for line in &mut mapped {
                line.words.sort_by_key(|word| word.start_ms);
            }

            Ok(Some(Lyrics::WordSynchronized {
                language,
                description: LYRICSFILE_ORIGIN.to_owned(),
                lines: mapped,
            }))
        } else {
            let mut content: Vec<(u32, String)> = lines
                .into_iter()
                .map(|line| (line.start_ms, line.text))
                .collect();
            content.sort_by_key(|entry| entry.0);

            Ok(Some(Lyrics::Synchronized {
                language,
                description: LYRICSFILE_ORIGIN.to_owned(),
                timestamp_format: TimestampFormat::Ms,
                content_type: SynchronizedLyricsType::Lyrics,
                content,
            }))
        }
    } else if let Some(plain) = plain {
        Ok(Some(Lyrics::Unsynchronized {
            language,
            description: LYRICSFILE_ORIGIN.to_owned(),
            text: plain,
        }))
    } else {
        Ok(None)
    }
}

/// Parses a leading LRC timestamp tag body (without brackets) into
/// milliseconds. Accepts `mm:ss` and 1-3 fraction digits after `.` or `,`.
fn parse_timestamp_tag(tag: &str) -> Option<u32> {
    let (minutes, rest) = tag.split_once(':')?;
    if minutes.is_empty() || !minutes.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    let (seconds, fraction) = rest.find(['.', ',']).map_or((rest, None), |index| {
        (&rest[..index], Some(&rest[index + 1..]))
    });

    if seconds.is_empty() || !seconds.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seconds: u32 = seconds.parse().ok()?;
    if seconds > 59 {
        return None;
    }

    let fraction_ms = match fraction {
        None => 0_u64,
        Some(fraction) => {
            if fraction.is_empty()
                || fraction.len() > 3
                || !fraction.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            let value: u64 = fraction.parse().ok()?;
            match fraction.len() {
                1 => value * 100,
                2 => value * 10,
                _ => value,
            }
        }
    };

    let minutes: u64 = minutes.parse().unwrap_or(u64::MAX);
    let total = minutes
        .saturating_mul(60_000)
        .saturating_add(u64::from(seconds) * 1000)
        .saturating_add(fraction_ms);

    Some(u32::try_from(total).unwrap_or(u32::MAX))
}

/// Metadata tag keys supported (and ignored) in LRC files.
fn metadata_tag_key(tag: &str) -> Option<&str> {
    let (key, _) = tag.split_once(':')?;
    let key = key.trim();
    if matches!(
        key.to_ascii_lowercase().as_str(),
        "ti" | "ar" | "al" | "by" | "offset" | "length"
    ) {
        Some(key)
    } else {
        None
    }
}

/// True when the line (already trimmed) starts with a valid timestamp tag.
fn has_leading_timestamp_tag(line: &str) -> bool {
    let Some(rest) = line.strip_prefix('[') else {
        return false;
    };
    let Some(end) = rest.find(']') else {
        return false;
    };
    parse_timestamp_tag(&rest[..end]).is_some()
}

/// Strips enhanced-LRC inline timestamp tags (`<mm:ss.xx>`) from a text.
fn strip_enhanced_tags(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;

    while let Some(start) = rest.find('<') {
        result.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('>')
            && parse_timestamp_tag(&after[..end]).is_some()
        {
            rest = &after[end + 1..];
            continue;
        }

        result.push('<');
        rest = after;
    }
    result.push_str(rest);
    result
}

/// Parses LRC text into sorted `(timestamp_ms, text)` entries.
pub fn parse_lrc_content(text: &str) -> Vec<(u32, String)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut entries: Vec<(u32, String)> = Vec::new();

    for raw_line in text.lines() {
        let mut rest = raw_line.trim();
        let mut timestamps: Vec<u32> = Vec::new();

        while let Some(after_open) = rest.strip_prefix('[') {
            let Some(end) = after_open.find(']') else {
                break;
            };
            let tag = &after_open[..end];

            if let Some(timestamp) = parse_timestamp_tag(tag) {
                timestamps.push(timestamp);
                rest = &after_open[end + 1..];
            } else if let Some(key) = metadata_tag_key(tag) {
                if key.eq_ignore_ascii_case("offset") {
                    println!("ignoring LRC [offset:] tag: [{tag}]");
                }
                rest = &after_open[end + 1..];
            } else {
                break;
            }
        }

        if timestamps.is_empty() {
            continue;
        }

        let line_text = strip_enhanced_tags(rest.trim());
        for timestamp in timestamps {
            entries.push((timestamp, line_text.clone()));
        }
    }

    entries.sort_by_key(|entry| entry.0);
    entries
}

/// Parses an LRC document into `Lyrics::Synchronized` (millisecond
/// timestamps, contentType Lyrics). Returns `None` when no timestamped line
/// exists.
pub fn parse_lrc(text: &str) -> Option<Lyrics> {
    let content = parse_lrc_content(text);
    if content.is_empty() {
        return None;
    }

    Some(Lyrics::Synchronized {
        language: String::new(),
        description: LRC_ORIGIN.to_owned(),
        timestamp_format: TimestampFormat::Ms,
        content_type: SynchronizedLyricsType::Lyrics,
        content,
    })
}

/// VAL-002 LRC text classifier: at least `LRC_MIN_TAGGED_LINES` non-empty
/// lines with a valid leading timestamp tag and those tagged lines are a
/// strict majority (`> LRC_MAJORITY_THRESHOLD`) of all non-empty lines.
#[must_use]
pub fn is_lrc_text(text: &str) -> bool {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut total = 0_usize;
    let mut tagged = 0_usize;

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        total += 1;
        if has_leading_timestamp_tag(line) {
            tagged += 1;
        }
    }

    tagged >= LRC_MIN_TAGGED_LINES && (tagged as f64) > (total as f64) * LRC_MAJORITY_THRESHOLD
}

/// True when the first non-empty line is an exact quoted `version: '1.0'` or
/// `version: "1.0"` line (REQ-012 sniff path entry condition).
fn has_lyricsfile_sniff(text: &str) -> bool {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(first) = text.lines().map(str::trim).find(|line| !line.is_empty()) else {
        return false;
    };

    first == "version: '1.0'" || first == "version: \"1.0\""
}

/// Detects an embedded Lyricsfile 1.0 YAML document in USLT content via the
/// marker or sniff path (REQ-012/VAL-007). Returns `None` when neither
/// matches or when the YAML document does not parse to usable lyrics.
#[must_use]
pub fn detect_embedded_lyricsfile(description: &str, text: &str) -> Option<Lyrics> {
    let marker_match = description.trim() == USLT_LYRICSFILE_MARKER;
    if !marker_match && !has_lyricsfile_sniff(text) {
        return None;
    }

    parse_lyricsfile(text).ok().flatten()
}

/// Classifies a USLT frame/document into the resulting `Lyrics` variant:
/// embedded Lyricsfile YAML first, then LRC text, then plain unsynchronized
/// (GUD-001 shared by local tag reading and the `/lyrics` server path).
#[must_use]
pub fn classify_uslt(language: String, description: String, text: &str) -> Lyrics {
    if let Some(embedded) = detect_embedded_lyricsfile(&description, text) {
        return embedded;
    }

    if is_lrc_text(text) {
        let content = parse_lrc_content(text);
        if !content.is_empty() {
            return Lyrics::Synchronized {
                language,
                description,
                timestamp_format: TimestampFormat::Ms,
                content_type: SynchronizedLyricsType::Lyrics,
                content,
            };
        }
    }

    Lyrics::Unsynchronized {
        language,
        description,
        text: text.to_owned(),
    }
}

/// Reads and parses a `.lyricsfile.yml`/`.yaml` sidecar. Any error,
/// oversize file or document without lyrics logs and returns `None`.
fn load_lyricsfile_sidecar(path: &Path) -> Option<Lyrics> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(err) => {
            println!("lyrics: cannot read sidecar {}: {err}", path.display());
            return None;
        }
    };

    if metadata.len() > MAX_LYRICSFILE_SIZE as u64 {
        println!(
            "lyrics: skipping oversized sidecar {} ({} bytes > {MAX_LYRICSFILE_SIZE})",
            path.display(),
            metadata.len()
        );
        return None;
    }

    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => {
            println!("lyrics: cannot read sidecar {}: {err}", path.display());
            return None;
        }
    };

    if bytes.len() > MAX_LYRICSFILE_SIZE {
        println!(
            "lyrics: skipping oversized sidecar {} ({} bytes > {MAX_LYRICSFILE_SIZE})",
            path.display(),
            bytes.len()
        );
        return None;
    }

    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => {
            println!(
                "lyrics: skipping non-UTF-8 sidecar {}: {err}",
                path.display()
            );
            return None;
        }
    };

    match parse_lyricsfile(&text) {
        Ok(Some(lyrics)) => Some(lyrics),
        Ok(None) => {
            println!(
                "lyrics: sidecar {} has no lyrics (instrumental/empty)",
                path.display()
            );
            None
        }
        Err(err) => {
            println!("lyrics: skipping invalid sidecar {}: {err}", path.display());
            None
        }
    }
}

/// Reads and parses a `.lrc` sidecar. Errors or documents without timed
/// lines log and return `None`.
fn load_lrc_sidecar(path: &Path) -> Option<Lyrics> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            println!("lyrics: cannot read LRC sidecar {}: {err}", path.display());
            return None;
        }
    };

    let lyrics = parse_lrc(&text);
    if lyrics.is_none() {
        println!(
            "lyrics: LRC sidecar {} has no timestamped lines",
            path.display()
        );
    }
    lyrics
}

/// Discovers the lyricsfile and `.lrc` sidecars for an audio file by reading
/// the parent directory once. The lyricsfile candidate prefers
/// `<base>.lyricsfile.yml` over `<base>.lyricsfile.yaml`; all names are
/// matched case-insensitively (REQ-002/REQ-003).
#[must_use]
pub fn discover_sidecars(audio_path: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let Some(parent) = audio_path.parent() else {
        return (None, None);
    };
    let directory = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };

    let Some(base) = audio_path.file_stem() else {
        return (None, None);
    };
    let base = base.to_string_lossy().to_lowercase();

    let Ok(entries) = std::fs::read_dir(directory) else {
        return (None, None);
    };

    let mut names: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().to_lowercase(),
                entry.path(),
            )
        })
        .collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));

    let find = |suffix: &str| -> Option<PathBuf> {
        let target = format!("{base}{suffix}");
        names
            .iter()
            .find(|(name, _)| *name == target)
            .map(|(_, path)| path.clone())
    };

    let lyricsfile = find(".lyricsfile.yml").or_else(|| find(".lyricsfile.yaml"));
    let lrc = find(".lrc");

    (lyricsfile, lrc)
}

/// Selects the winning lyrics candidate per the amended REQ-001 ordering:
/// word-synced (lyricsfile sidecar > USLT), line-synced (lyricsfile sidecar
/// > `.lrc` sidecar > SYLT > USLT-LRC), plain (lyricsfile sidecar > USLT).
#[must_use]
pub fn select_lyrics(
    lyricsfile: Option<Lyrics>,
    lrc: Option<Lyrics>,
    sylt: Option<Lyrics>,
    uslt: Option<Lyrics>,
) -> Option<Lyrics> {
    let mut best: Option<(u8, Lyrics)> = None;
    let mut consider = |rank: u8, candidate: Lyrics| {
        if best.as_ref().is_none_or(|(best_rank, _)| rank < *best_rank) {
            best = Some((rank, candidate));
        }
    };

    if let Some(candidate) = lyricsfile {
        let rank = match candidate {
            Lyrics::WordSynchronized { .. } => 0,
            Lyrics::Synchronized { .. } => 2,
            Lyrics::Unsynchronized { .. } => 6,
        };
        consider(rank, candidate);
    }

    if let Some(candidate) = uslt {
        let rank = match candidate {
            Lyrics::WordSynchronized { .. } => 1,
            Lyrics::Synchronized { .. } => 5,
            Lyrics::Unsynchronized { .. } => 7,
        };
        consider(rank, candidate);
    }

    if let Some(candidate) = lrc {
        let rank = match candidate {
            Lyrics::WordSynchronized { .. } => 0,
            Lyrics::Synchronized { .. } => 3,
            Lyrics::Unsynchronized { .. } => 6,
        };
        consider(rank, candidate);
    }

    if let Some(candidate) = sylt {
        let rank = match candidate {
            Lyrics::WordSynchronized { .. } => 0,
            Lyrics::Synchronized { .. } => 4,
            Lyrics::Unsynchronized { .. } => 6,
        };
        consider(rank, candidate);
    }

    best.map(|(_, candidate)| candidate)
}

/// Resolves the winning lyrics for an audio file path: sidecar discovery and
/// parsing plus the tag candidates (first SYLT frame, first classified USLT
/// frame), skipping missing/unreadable/invalid sources and falling through.
#[must_use]
pub fn resolve_lyrics_for_file(
    audio_path: &Path,
    sylt: Option<Lyrics>,
    uslt: Option<Lyrics>,
) -> Option<Lyrics> {
    let (lyricsfile_path, lrc_path) = discover_sidecars(audio_path);

    let lyricsfile = lyricsfile_path.as_deref().and_then(load_lyricsfile_sidecar);
    let lrc = lrc_path.as_deref().and_then(load_lrc_sidecar);

    select_lyrics(lyricsfile, lrc, sylt, uslt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataloading::songinfo::{Word, WordSynchronizedLine};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    const FIXTURE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/lyrics");

    fn fixture(name: &str) -> String {
        let path = Path::new(FIXTURE_DIR).join(name);
        std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
    }

    fn word_synced_expected() -> Lyrics {
        Lyrics::WordSynchronized {
            language: "en".to_owned(),
            description: "lyricsfile".to_owned(),
            lines: vec![
                WordSynchronizedLine {
                    text: "Hello fixture world".to_owned(),
                    start_ms: 1200,
                    end_ms: Some(2800),
                    words: vec![
                        Word {
                            text: "Hello ".to_owned(),
                            start_ms: 1200,
                            end_ms: Some(1900),
                        },
                        Word {
                            text: "fixture ".to_owned(),
                            start_ms: 1900,
                            end_ms: Some(2400),
                        },
                        Word {
                            text: "world".to_owned(),
                            start_ms: 2400,
                            end_ms: Some(2800),
                        },
                    ],
                },
                WordSynchronizedLine {
                    text: "Second line carries no word timing".to_owned(),
                    start_ms: 4000,
                    end_ms: Some(6000),
                    words: Vec::new(),
                },
            ],
        }
    }

    fn sample_lrc_expected() -> Lyrics {
        Lyrics::Synchronized {
            language: String::new(),
            description: "lrc".to_owned(),
            timestamp_format: TimestampFormat::Ms,
            content_type: SynchronizedLyricsType::Lyrics,
            content: vec![
                (12_000, "Chorus line".to_owned()),
                (15_505, "Second line".to_owned()),
                (20_000, "No fraction line".to_owned()),
                (105_300, "Chorus line".to_owned()),
            ],
        }
    }

    fn sylt_lyrics() -> Lyrics {
        Lyrics::Synchronized {
            language: "eng".to_owned(),
            description: String::new(),
            timestamp_format: TimestampFormat::Ms,
            content_type: SynchronizedLyricsType::Lyrics,
            content: vec![(0, "SYLT line".to_owned())],
        }
    }

    fn plain_uslt(text: &str) -> Lyrics {
        Lyrics::Unsynchronized {
            language: "eng".to_owned(),
            description: String::new(),
            text: text.to_owned(),
        }
    }

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "danceinterpreter_lyricsfile_{}_{}_{}",
                std::process::id(),
                label,
                unique
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn write(&self, name: &str, content: &str) -> PathBuf {
            let path = self.path.join(name);
            std::fs::write(&path, content).expect("write temp file");
            path
        }

        fn audio(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn parses_word_synced_fixture() {
        assert_eq!(
            parse_lyricsfile(&fixture("word-synced.lyricsfile.yml")).unwrap(),
            Some(word_synced_expected())
        );
    }

    #[test]
    fn parses_line_synced_fixture() {
        let expected = Lyrics::Synchronized {
            language: "en".to_owned(),
            description: "lyricsfile".to_owned(),
            timestamp_format: TimestampFormat::Ms,
            content_type: SynchronizedLyricsType::Lyrics,
            content: vec![
                (1000, "First line".to_owned()),
                (2500, "Second line".to_owned()),
            ],
        };

        assert_eq!(
            parse_lyricsfile(&fixture("line-synced.lyricsfile.yml")).unwrap(),
            Some(expected)
        );
    }

    #[test]
    fn parses_plain_only_fixture() {
        let expected = Lyrics::Unsynchronized {
            language: String::new(),
            description: "lyricsfile".to_owned(),
            text: "First plain line\nSecond plain line\n".to_owned(),
        };

        assert_eq!(
            parse_lyricsfile(&fixture("plain-only.lyricsfile.yml")).unwrap(),
            Some(expected)
        );
    }

    #[test]
    fn instrumental_and_bad_fixtures() {
        assert_eq!(
            parse_lyricsfile(&fixture("instrumental.lyricsfile.yml")).unwrap(),
            None
        );
        assert!(parse_lyricsfile(&fixture("bad-version.lyricsfile.yml")).is_err());
        assert!(parse_lyricsfile(&fixture("duplicate-key.lyricsfile.yml")).is_err());
    }

    #[test]
    fn rejects_malformed_oversize_and_unsafe_yaml() {
        // Oversize document.
        let mut oversized = String::from("version: '1.0'\nplain: |\n");
        oversized.push_str(&"a".repeat(MAX_LYRICSFILE_SIZE));
        assert!(parse_lyricsfile(&oversized).is_err());

        // Multiple YAML documents.
        let multi = "version: '1.0'\nplain: one\n---\nversion: '1.0'\nplain: two\n";
        assert!(parse_lyricsfile(multi).is_err());

        // Custom tags.
        let tagged = "version: '1.0'\nplain: !custom hi\n";
        assert!(parse_lyricsfile(tagged).is_err());

        // Malformed YAML.
        assert!(parse_lyricsfile("version: '1.0'\nlines: [unclosed\n").is_err());

        // Empty lines sequence and no plain -> no lyrics.
        assert_eq!(
            parse_lyricsfile("version: '1.0'\nlines: []\n").unwrap(),
            None
        );
        assert_eq!(parse_lyricsfile("version: '1.0'\n").unwrap(), None);

        // Unquoted numeric version is not the exact string "1.0".
        assert!(parse_lyricsfile("version: 1.0\nplain: hi\n").is_err());
    }

    #[test]
    fn sorts_word_lines_and_words_stably() {
        let yaml = r"
version: '1.0'
lines:
  - text: 'later line'
    start_ms: 500
    words:
      - { text: 'b', start_ms: 700 }
      - { text: 'a', start_ms: 600 }
  - text: 'first line'
    start_ms: 100
    words:
      - { text: 'c', start_ms: 50 }
";
        let Lyrics::WordSynchronized { lines, .. } = parse_lyricsfile(yaml).unwrap().unwrap()
        else {
            panic!("expected word-synchronized");
        };

        assert_eq!(lines[0].text, "first line");
        assert_eq!(lines[1].text, "later line");
        assert_eq!(lines[1].words[0].text, "a");
        assert_eq!(lines[1].words[1].text, "b");
    }

    #[test]
    fn parses_sample_lrc_fixture() {
        assert_eq!(
            parse_lrc(&fixture("sample.lrc")),
            Some(sample_lrc_expected())
        );
    }

    #[test]
    fn lrc_handles_bom_crlf_and_yaml_bom_crlf() {
        let lrc = fixture("sample.lrc");
        let bom_crlf = format!("\u{feff}{}", lrc.replace('\n', "\r\n"));
        assert_eq!(parse_lrc(&bom_crlf), Some(sample_lrc_expected()));

        let yaml = fixture("word-synced.lyricsfile.yml");
        let bom_crlf_yaml = format!("\u{feff}{}", yaml.replace('\n', "\r\n"));
        assert_eq!(
            parse_lyricsfile(&bom_crlf_yaml).unwrap(),
            Some(word_synced_expected())
        );
    }

    #[test]
    fn lrc_fraction_widths_comma_enhanced_tags_and_clamping() {
        let text = "\
[00:01.5]Tenth
[00:02.50]Centi
[00:03.500]Milli
[00:04,25]Comma
[00:05]Hello <00:06.00>world
[00:06]bad frac [00:07.1234]ignored
[00:99]invalid seconds
[999999999999999999999999999:00]huge
garbage line";
        let content = parse_lrc_content(text);

        assert_eq!(
            content,
            vec![
                (1500, "Tenth".to_owned()),
                (2500, "Centi".to_owned()),
                (3500, "Milli".to_owned()),
                (4250, "Comma".to_owned()),
                (5000, "Hello world".to_owned()),
                (6000, "bad frac [00:07.1234]ignored".to_owned()),
                (u32::MAX, "huge".to_owned()),
            ]
        );
    }

    #[test]
    fn lrc_ignores_offset_and_metadata() {
        let text = "[offset:+500]\n[ti:Title]\n[00:01.00]Line\n[00:02.00]Next\n";
        assert_eq!(
            parse_lrc_content(text),
            vec![(1000, "Line".to_owned()), (2000, "Next".to_owned()),]
        );
    }

    #[test]
    fn lrc_classifier_threshold() {
        // Positive: two tagged lines.
        assert!(is_lrc_text("[00:01.00]one\n[00:02.00]two\n"));
        // Positive: strict majority 2/3.
        assert!(is_lrc_text("[00:01.00]one\n[00:02.00]two\nplain\n"));
        // Negative: only one tagged line.
        assert!(!is_lrc_text("[00:01.00]one\nplain\n"));
        // Negative: strict-majority edge 2/4.
        assert!(!is_lrc_text("[00:01.00]one\n[00:02.00]two\nplain\nmore\n"));
        // Negative: prose mentioning a timestamp-like string mid-line.
        assert!(!is_lrc_text(
            "The intro at [00:12.00] is nice\nAnd the ending too\n"
        ));
        // Metadata tags count as non-empty untagged lines (2/4 is not a
        // strict majority).
        assert!(!is_lrc_text(
            "[ti:Title]\n[ar:Artist]\n[00:01]one\n[00:02]two\n"
        ));
        // Fraction widths and comma are accepted by the classifier.
        assert!(is_lrc_text("[0:01.5]one\n[00:02,25]two\n"));
    }

    #[test]
    fn embedded_lyricsfile_detection() {
        let yaml = fixture("word-synced.lyricsfile.yml");

        // Marker path (trimmed).
        assert_eq!(
            detect_embedded_lyricsfile(" LYRICSFILE ", &yaml),
            Some(word_synced_expected())
        );

        // Sniff path with empty description.
        assert_eq!(
            detect_embedded_lyricsfile("", &yaml),
            Some(word_synced_expected())
        );

        // Sniff path with double quotes.
        let double_quoted = "version: \"1.0\"\nplain: |\n  Sniffed plain\n";
        assert_eq!(
            detect_embedded_lyricsfile("", double_quoted),
            Some(Lyrics::Unsynchronized {
                language: String::new(),
                description: "lyricsfile".to_owned(),
                text: "Sniffed plain\n".to_owned(),
            })
        );

        // Marker on garbage is disregarded.
        assert_eq!(
            detect_embedded_lyricsfile("LYRICSFILE", "not a yaml document: ["),
            None
        );

        // Prose starting with a version:-like line stays plain.
        let prose = "version: notes about this song\nline two\n";
        assert_eq!(detect_embedded_lyricsfile("", prose), None);
        assert_eq!(
            classify_uslt("eng".to_owned(), String::new(), prose),
            plain_uslt(prose)
        );
    }

    #[test]
    fn uslt_classification() {
        // LRC text becomes Synchronized with carried language/description.
        let lrc = "[00:01.00]line one\n[00:02.50]line two\n";
        let lyrics = classify_uslt("eng".to_owned(), "desc".to_owned(), lrc);
        assert_eq!(
            lyrics,
            Lyrics::Synchronized {
                language: "eng".to_owned(),
                description: "desc".to_owned(),
                timestamp_format: TimestampFormat::Ms,
                content_type: SynchronizedLyricsType::Lyrics,
                content: vec![(1000, "line one".to_owned()), (2500, "line two".to_owned()),],
            }
        );

        // Plain prose stays Unsynchronized.
        assert_eq!(
            classify_uslt("eng".to_owned(), String::new(), "line one\nline two"),
            plain_uslt("line one\nline two")
        );

        // Marker on non-YAML LRC text falls through to LRC classification.
        let lyrics = classify_uslt("eng".to_owned(), "LYRICSFILE".to_owned(), lrc);
        assert!(matches!(lyrics, Lyrics::Synchronized { .. }));
    }

    #[test]
    fn resolution_order_matrix() {
        let word = word_synced_expected();
        let line = Lyrics::Synchronized {
            language: "en".to_owned(),
            description: "lyricsfile".to_owned(),
            timestamp_format: TimestampFormat::Ms,
            content_type: SynchronizedLyricsType::Lyrics,
            content: vec![(1000, "First line".to_owned())],
        };
        let plain_sidecar = Lyrics::Unsynchronized {
            language: String::new(),
            description: "lyricsfile".to_owned(),
            text: "plain".to_owned(),
        };
        let lrc = sample_lrc_expected();
        let sylt = sylt_lyrics();
        let uslt_word = word_synced_expected();
        let uslt_line = classify_uslt("eng".to_owned(), String::new(), "[00:01]one\n[00:02]two\n");
        let uslt_plain = plain_uslt("plain");

        // Word sidecar beats everything.
        assert_eq!(
            select_lyrics(
                Some(word.clone()),
                Some(lrc.clone()),
                Some(sylt.clone()),
                Some(uslt_word.clone())
            ),
            Some(word)
        );
        // Word USLT beats SYLT and line sidecar (AC-018).
        assert_eq!(
            select_lyrics(
                Some(line.clone()),
                Some(lrc.clone()),
                Some(sylt.clone()),
                Some(uslt_word.clone())
            ),
            Some(uslt_word)
        );
        // Line sidecar beats .lrc/SYLT/USLT-LRC.
        assert_eq!(
            select_lyrics(
                Some(line.clone()),
                Some(lrc.clone()),
                Some(sylt.clone()),
                Some(uslt_line.clone())
            ),
            Some(line)
        );
        // .lrc beats SYLT and USLT-LRC (AC-002).
        assert_eq!(
            select_lyrics(
                None,
                Some(lrc.clone()),
                Some(sylt.clone()),
                Some(uslt_line.clone())
            ),
            Some(lrc)
        );
        // SYLT beats USLT-LRC (AC-003).
        assert_eq!(
            select_lyrics(None, None, Some(sylt.clone()), Some(uslt_line.clone())),
            Some(sylt.clone())
        );
        // USLT-LRC beats plain sidecar (line kind beats plain kind).
        assert_eq!(
            select_lyrics(
                Some(plain_sidecar.clone()),
                None,
                None,
                Some(uslt_line.clone())
            ),
            Some(uslt_line)
        );
        // Plain-only sidecar loses to SYLT (AC-019).
        assert_eq!(
            select_lyrics(Some(plain_sidecar.clone()), None, Some(sylt.clone()), None),
            Some(sylt)
        );
        // Plain sidecar beats plain USLT (AC-019).
        assert_eq!(
            select_lyrics(
                Some(plain_sidecar.clone()),
                None,
                None,
                Some(uslt_plain.clone())
            ),
            Some(plain_sidecar)
        );
        // Plain USLT is the last resort.
        assert_eq!(
            select_lyrics(None, None, None, Some(uslt_plain.clone())),
            Some(uslt_plain)
        );
        // No candidates -> None.
        assert_eq!(select_lyrics(None, None, None, None), None);
    }

    #[test]
    fn sidecar_discovery_and_priority() {
        let dir = TempDir::new("sidecars");
        let audio = dir.audio("Song.MP3");
        dir.write(
            "Song.LYRICSFILE.YML",
            &fixture("word-synced.lyricsfile.yml"),
        );
        dir.write(
            "song.lyricsfile.yaml",
            &fixture("line-synced.lyricsfile.yml"),
        );
        dir.write("SONG.LRC", &fixture("sample.lrc"));

        let (lyricsfile, lrc) = discover_sidecars(&audio);
        assert_eq!(
            lyricsfile.unwrap().file_name().unwrap().to_string_lossy(),
            "Song.LYRICSFILE.YML"
        );
        assert_eq!(
            lrc.unwrap().file_name().unwrap().to_string_lossy(),
            "SONG.LRC"
        );

        assert_eq!(
            resolve_lyrics_for_file(&audio, Some(sylt_lyrics()), None),
            Some(word_synced_expected())
        );

        // Without the .yml, .yaml is used.
        std::fs::remove_file(dir.audio("Song.LYRICSFILE.YML")).unwrap();
        assert_eq!(
            resolve_lyrics_for_file(&audio, Some(sylt_lyrics()), None),
            Some(Lyrics::Synchronized {
                language: "en".to_owned(),
                description: "lyricsfile".to_owned(),
                timestamp_format: TimestampFormat::Ms,
                content_type: SynchronizedLyricsType::Lyrics,
                content: vec![
                    (1000, "First line".to_owned()),
                    (2500, "Second line".to_owned()),
                ],
            })
        );
    }

    #[test]
    fn lrc_sidecar_beats_sylt_and_uslt() {
        let dir = TempDir::new("lrc_beats_sylt");
        let audio = dir.audio("track.mp3");
        dir.write("track.lrc", &fixture("sample.lrc"));

        let uslt = classify_uslt("eng".to_owned(), String::new(), "[00:01]one\n[00:02]two\n");
        assert_eq!(
            resolve_lyrics_for_file(&audio, Some(sylt_lyrics()), Some(uslt)),
            Some(sample_lrc_expected())
        );
    }

    #[test]
    fn tag_only_resolution_and_uslt_conversion() {
        let dir = TempDir::new("tag_only");
        let audio = dir.audio("track.mp3");

        // SYLT wins over USLT-LRC and plain USLT (AC-003).
        let uslt_lrc = classify_uslt("eng".to_owned(), String::new(), "[00:01]one\n[00:02]two\n");
        assert_eq!(
            resolve_lyrics_for_file(&audio, Some(sylt_lyrics()), Some(uslt_lrc)),
            Some(sylt_lyrics())
        );

        // USLT-LRC is converted when it is the only source (AC-004).
        let uslt_lrc = classify_uslt("eng".to_owned(), String::new(), "[00:01]one\n[00:02]two\n");
        assert_eq!(
            resolve_lyrics_for_file(&audio, None, Some(uslt_lrc)),
            Some(Lyrics::Synchronized {
                language: "eng".to_owned(),
                description: String::new(),
                timestamp_format: TimestampFormat::Ms,
                content_type: SynchronizedLyricsType::Lyrics,
                content: vec![(1000, "one".to_owned()), (2000, "two".to_owned()),],
            })
        );

        // Plain USLT stays plain (AC-005).
        let plain = classify_uslt("eng".to_owned(), String::new(), "plain line");
        assert_eq!(
            resolve_lyrics_for_file(&audio, None, Some(plain)),
            Some(plain_uslt("plain line"))
        );
    }

    #[test]
    fn embedded_uslt_beats_sylt_without_sidecar() {
        let dir = TempDir::new("embedded_uslt");
        let audio = dir.audio("track.mp3");
        let yaml = fixture("word-synced.lyricsfile.yml");
        let uslt = classify_uslt("eng".to_owned(), "LYRICSFILE".to_owned(), &yaml);

        assert_eq!(
            resolve_lyrics_for_file(&audio, Some(sylt_lyrics()), Some(uslt)),
            Some(word_synced_expected())
        );

        // A line-synced sidecar does not beat the word-synced USLT (word
        // kind beats line kind, amended REQ-001).
        dir.write(
            "track.lyricsfile.yml",
            &fixture("line-synced.lyricsfile.yml"),
        );
        assert_eq!(
            resolve_lyrics_for_file(
                &audio,
                Some(sylt_lyrics()),
                Some(classify_uslt(
                    "eng".to_owned(),
                    "LYRICSFILE".to_owned(),
                    &yaml
                ))
            ),
            Some(word_synced_expected())
        );

        // A word-synced sidecar wins over the embedded USLT (same kind,
        // sidecar ahead of tag, AC-013).
        let sidecar = "version: '1.0'\nlines:\n  - text: 'Sidecar wins'\n    start_ms: 100\n    words:\n      - { text: 'Sidecar wins', start_ms: 100 }\n";
        dir.write("track.lyricsfile.yml", sidecar);
        assert_eq!(
            resolve_lyrics_for_file(
                &audio,
                Some(sylt_lyrics()),
                Some(classify_uslt(
                    "eng".to_owned(),
                    "LYRICSFILE".to_owned(),
                    &yaml
                ))
            ),
            Some(Lyrics::WordSynchronized {
                language: String::new(),
                description: "lyricsfile".to_owned(),
                lines: vec![WordSynchronizedLine {
                    text: "Sidecar wins".to_owned(),
                    start_ms: 100,
                    end_ms: None,
                    words: vec![Word {
                        text: "Sidecar wins".to_owned(),
                        start_ms: 100,
                        end_ms: None,
                    }],
                }],
            })
        );
    }

    #[test]
    fn plain_only_sidecar_loses_to_sylt_but_beats_plain_uslt() {
        let dir = TempDir::new("plain_sidecar");
        let audio = dir.audio("track.mp3");
        dir.write(
            "track.lyricsfile.yml",
            &fixture("plain-only.lyricsfile.yml"),
        );

        let expected_plain = Lyrics::Unsynchronized {
            language: String::new(),
            description: "lyricsfile".to_owned(),
            text: "First plain line\nSecond plain line\n".to_owned(),
        };

        // Plain sidecar loses to SYLT (AC-019).
        assert_eq!(
            resolve_lyrics_for_file(
                &audio,
                Some(sylt_lyrics()),
                Some(plain_uslt("Hello\nworld"))
            ),
            Some(sylt_lyrics())
        );

        // Plain sidecar beats plain USLT (AC-019).
        assert_eq!(
            resolve_lyrics_for_file(&audio, None, Some(plain_uslt("Hello\nworld"))),
            Some(expected_plain)
        );
    }

    #[test]
    fn invalid_sidecars_fall_through() {
        // Bad version falls through to SYLT.
        let dir = TempDir::new("bad_version");
        let audio = dir.audio("track.mp3");
        dir.write(
            "track.lyricsfile.yml",
            &fixture("bad-version.lyricsfile.yml"),
        );
        assert_eq!(
            resolve_lyrics_for_file(&audio, Some(sylt_lyrics()), None),
            Some(sylt_lyrics())
        );

        // Duplicate keys fall through to the .lrc sidecar.
        let dir = TempDir::new("duplicate_key");
        let audio = dir.audio("track.mp3");
        dir.write(
            "track.lyricsfile.yml",
            &fixture("duplicate-key.lyricsfile.yml"),
        );
        dir.write("track.lrc", &fixture("sample.lrc"));
        assert_eq!(
            resolve_lyrics_for_file(&audio, Some(sylt_lyrics()), None),
            Some(sample_lrc_expected())
        );

        // Oversized sidecar falls through to SYLT.
        let dir = TempDir::new("oversized");
        let audio = dir.audio("track.mp3");
        let mut oversized = String::from("version: '1.0'\nplain: |\n");
        oversized.push_str(&"a".repeat(MAX_LYRICSFILE_SIZE));
        dir.write("track.lyricsfile.yml", &oversized);
        assert_eq!(
            resolve_lyrics_for_file(&audio, Some(sylt_lyrics()), None),
            Some(sylt_lyrics())
        );

        // Instrumental sidecar falls through to SYLT.
        let dir = TempDir::new("instrumental");
        let audio = dir.audio("track.mp3");
        dir.write(
            "track.lyricsfile.yml",
            &fixture("instrumental.lyricsfile.yml"),
        );
        assert_eq!(
            resolve_lyrics_for_file(&audio, Some(sylt_lyrics()), None),
            Some(sylt_lyrics())
        );

        // Malformed YAML falls through to plain USLT.
        let dir = TempDir::new("malformed");
        let audio = dir.audio("track.mp3");
        dir.write("track.lyricsfile.yml", "version: '1.0'\nlines: [oops\n");
        assert_eq!(
            resolve_lyrics_for_file(&audio, None, Some(plain_uslt("plain"))),
            Some(plain_uslt("plain"))
        );
    }
}
