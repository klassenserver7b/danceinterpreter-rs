//! Lyrics presentation logic: normalization of ID3 `SYLT`/`USLT` content
//! into display lines, presentation-mode resolution and 4-line window
//! selection. Everything here is a pure function of its inputs so the
//! whole chain is unit-testable without any UI.

use crate::dataloading::songinfo::{Lyrics, TimestampFormat};

/// One normalized displayable lyric line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LyricLine {
    /// SYLT/word-synced timestamp in milliseconds; `None` for USLT-derived
    /// lines.
    pub timestamp_ms: Option<u32>,
    /// When the line's vocals end, when the source carries it (Lyricsfile
    /// `end_ms`); `None` for LRC- and SYLT-derived lines.
    pub end_ms: Option<u32>,
    pub text: String,
    /// Per-word timing spans for word-synchronized lines; empty for
    /// line-synchronized and plain sources.
    pub words: Vec<WordSpan>,
}

/// One normalized timed word span within a [`LyricLine`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordSpan {
    pub text: String,
    pub start_ms: u32,
    pub end_ms: Option<u32>,
}

/// Resolved presentation mode for the current item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LyricsViewMode {
    /// Toggle off, no usable lyrics, static or blank item.
    Off,
    /// SYLT + live Traktor position + autoscroll ON.
    SynchronizedAuto,
    /// SYLT without auto (autoscroll off or no live position).
    SynchronizedManual,
    /// USLT only.
    UnsynchronizedManual,
    /// Word-synced lyrics + live Traktor position + autoscroll ON.
    WordSynchronizedAuto,
    /// Word-synced lyrics without auto (autoscroll off or no live position).
    WordSynchronizedManual,
}

/// Presentation mode for the current item, given the operator toggles, the
/// item's lyrics and the live Traktor position (seconds). SYLT frames with
/// no content and empty USLT text count as "no lyrics". With the
/// word-emphasis toggle off, word-synced lyrics fall back to the
/// line-synced modes (every word-synced line carries its own `start_ms`).
#[must_use]
pub fn resolve_lyrics_mode(
    show_lyrics: bool,
    autoscroll: bool,
    word_emphasis: bool,
    lyrics: Option<&Lyrics>,
    live_position_secs: Option<f64>,
) -> LyricsViewMode {
    if !show_lyrics {
        return LyricsViewMode::Off;
    }

    match lyrics {
        None => LyricsViewMode::Off,
        Some(Lyrics::Synchronized { content, .. }) if content.is_empty() => LyricsViewMode::Off,
        Some(Lyrics::Synchronized { .. }) => {
            if autoscroll && live_position_secs.is_some() {
                LyricsViewMode::SynchronizedAuto
            } else {
                LyricsViewMode::SynchronizedManual
            }
        }
        Some(Lyrics::Unsynchronized { text, .. }) => {
            if text.trim().is_empty() {
                LyricsViewMode::Off
            } else {
                LyricsViewMode::UnsynchronizedManual
            }
        }
        Some(Lyrics::WordSynchronized { lines, .. }) if lines.is_empty() => LyricsViewMode::Off,
        Some(Lyrics::WordSynchronized { .. }) => {
            // Line-synced fallback for the same autoscroll/manual split;
            // with emphasis on, the word variants mirror it.
            let line_mode = if autoscroll && live_position_secs.is_some() {
                LyricsViewMode::SynchronizedAuto
            } else {
                LyricsViewMode::SynchronizedManual
            };

            if word_emphasis {
                match line_mode {
                    LyricsViewMode::SynchronizedAuto => LyricsViewMode::WordSynchronizedAuto,
                    _ => LyricsViewMode::WordSynchronizedManual,
                }
            } else {
                line_mode
            }
        }
    }
}

/// Step and range of the operator word-sync offset (milliseconds).
pub const WORD_SYNC_OFFSET_STEP_MS: i32 = 100;
pub const WORD_SYNC_OFFSET_LIMIT_MS: i32 = 2000;

/// Moves the word-sync offset by `delta_ms`, clamped to
/// ±[`WORD_SYNC_OFFSET_LIMIT_MS`].
#[must_use]
pub fn step_word_sync_offset(current_ms: i32, delta_ms: i32) -> i32 {
    current_ms
        .saturating_add(delta_ms)
        .clamp(-WORD_SYNC_OFFSET_LIMIT_MS, WORD_SYNC_OFFSET_LIMIT_MS)
}

/// Playback position that drives word-synced lyrics: the operator offset
/// delays them when positive and advances them when negative. Other lyric
/// sources are returned unchanged.
#[must_use]
pub fn word_sync_position_ms(position_ms: f64, lyrics: Option<&Lyrics>, offset_ms: i32) -> f64 {
    match lyrics {
        Some(Lyrics::WordSynchronized { .. }) => position_ms - f64::from(offset_ms),
        _ => position_ms,
    }
}

/// Canonical text of an instrumental marker row: three notes.
pub const INSTRUMENTAL_NOTES_TEXT: &str = "\u{266A} \u{266A} \u{266A}";
/// Minimum silence between a line's vocals ending and the next line
/// starting for the gap to count as an instrumental break.
pub const INSTRUMENTAL_BREAK_MIN_MS: u32 = 4_000;
/// Assumed vocal duration of a line whose source carries no end time
/// (LRC, SYLT): a break can only start after it.
const NOMINAL_LINE_DURATION_MS: u32 = 4_000;

/// Whether a line consists solely of note glyphs (`♩ ♪ ♫ ♬`) and
/// whitespace — the convention marking an instrumental section.
#[must_use]
pub fn is_instrumental_marker(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty()
        && trimmed.chars().all(|character| {
            character.is_whitespace() || ('\u{2669}'..='\u{266C}').contains(&character)
        })
}

/// When the vocals of `line` (starting at `start_ms`) end: the line's own
/// end time, else its last word's end or start, else a nominal duration —
/// never later than the next line.
fn vocal_end_ms(line: &LyricLine, start_ms: u32, next_start_ms: u32) -> u32 {
    line.end_ms
        .or_else(|| {
            line.words
                .last()
                .and_then(|word| word.end_ms.or(Some(word.start_ms)))
        })
        .unwrap_or_else(|| start_ms.saturating_add(NOMINAL_LINE_DURATION_MS))
        .min(next_start_ms)
}

/// The instrumental break containing `position_ms`, as the index of the
/// line after which it lies and the moment the break starts: the line's
/// vocals must have ended at least [`INSTRUMENTAL_BREAK_MIN_MS`] before
/// the next line starts, and the next line must not have started yet.
#[must_use]
pub fn instrumental_break_after(lines: &[LyricLine], position_ms: f64) -> Option<(usize, u32)> {
    for (index, line) in lines.iter().enumerate() {
        let (Some(start_ms), Some(next)) = (line.timestamp_ms, lines.get(index + 1)) else {
            continue;
        };
        let Some(next_start_ms) = next.timestamp_ms else {
            continue;
        };

        let break_start_ms = vocal_end_ms(line, start_ms, next_start_ms);
        if next_start_ms.saturating_sub(break_start_ms) >= INSTRUMENTAL_BREAK_MIN_MS
            && position_ms >= f64::from(break_start_ms)
            && position_ms < f64::from(next_start_ms)
        {
            return Some((index, break_start_ms));
        }
    }

    None
}

/// Splices a three-note marker after the current line when the live
/// position is inside an instrumental break, returning the lines to show
/// and the index of the (now current) marker.
#[must_use]
pub fn insert_instrumental_break(
    lines: Vec<LyricLine>,
    current: usize,
    position_ms: f64,
) -> (Vec<LyricLine>, usize) {
    let Some((index, break_start_ms)) = instrumental_break_after(&lines, position_ms) else {
        return (lines, current);
    };
    if index != current {
        return (lines, current);
    }

    let break_end_ms = lines.get(index + 1).and_then(|line| line.timestamp_ms);
    let mut lines = lines;
    lines.insert(
        index + 1,
        LyricLine {
            timestamp_ms: Some(break_start_ms),
            end_ms: break_end_ms,
            text: INSTRUMENTAL_NOTES_TEXT.to_owned(),
            words: Vec::new(),
        },
    );

    (lines, index + 1)
}

/// Normalizes lyrics into display lines: SYLT entries are sorted by
/// timestamp, whitespace-only entries are dropped and MPEG-frame
/// timestamps are converted to milliseconds; USLT text is split on
/// newlines, trimmed and emptied of blank lines. Lines consisting only
/// of note glyphs mark instrumental sections and become the canonical
/// three-note motif.
#[must_use]
pub fn normalize_lyrics(lyrics: &Lyrics) -> Vec<LyricLine> {
    match lyrics {
        Lyrics::Synchronized {
            content,
            timestamp_format,
            ..
        } => {
            let mut entries: Vec<(u32, &str)> = content
                .iter()
                .map(|(timestamp, text)| (*timestamp, text.as_str()))
                .collect();
            // Stable sort: entries with equal timestamps keep their order.
            entries.sort_by_key(|entry| entry.0);

            entries
                .into_iter()
                .filter(|&(_, text)| !text.trim().is_empty())
                .map(|(timestamp, text)| {
                    display_line(
                        Some(convert_timestamp(timestamp, *timestamp_format)),
                        None,
                        text,
                        Vec::new(),
                    )
                })
                .collect()
        }
        Lyrics::Unsynchronized { text, .. } => text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| display_line(None, None, line, Vec::new()))
            .collect(),
        Lyrics::WordSynchronized { lines, .. } => {
            let mut entries: Vec<_> = lines.iter().collect();
            // Stable sort: lines with equal start timestamps keep their order.
            entries.sort_by_key(|line| line.start_ms);

            entries
                .into_iter()
                .filter(|line| !line.text.trim().is_empty())
                .map(|line| {
                    let mut words: Vec<WordSpan> = line
                        .words
                        .iter()
                        .map(|word| WordSpan {
                            text: word.text.clone(),
                            start_ms: word.start_ms,
                            end_ms: word.end_ms,
                        })
                        .collect();
                    // Stable sort: equal-start words keep their document order.
                    words.sort_by_key(|word| word.start_ms);

                    display_line(Some(line.start_ms), line.end_ms, &line.text, words)
                })
                .collect()
        }
    }
}

/// One display line: a line consisting only of note glyphs marks an
/// instrumental section and becomes the canonical three-note motif
/// without word timing; anything else is trimmed as is.
fn display_line(
    timestamp_ms: Option<u32>,
    end_ms: Option<u32>,
    text: &str,
    words: Vec<WordSpan>,
) -> LyricLine {
    let text = text.trim();
    if is_instrumental_marker(text) {
        return LyricLine {
            timestamp_ms,
            end_ms,
            text: INSTRUMENTAL_NOTES_TEXT.to_owned(),
            words: Vec::new(),
        };
    }

    LyricLine {
        timestamp_ms,
        end_ms,
        text: text.to_owned(),
        words,
    }
}

/// SYLT timestamp unit to milliseconds.
fn convert_timestamp(timestamp: u32, format: TimestampFormat) -> u32 {
    match format {
        TimestampFormat::Ms => timestamp,
        // One MPEG-1 Layer III frame at 44.1 kHz is 1152 samples ≈ 26.12 ms;
        // fixed-point math keeps the rounding deterministic.
        TimestampFormat::Mpeg => {
            u32::try_from((u64::from(timestamp) * 2612 + 50) / 100).unwrap_or(u32::MAX)
        }
    }
}

/// Index of the current line for a playback position (milliseconds): the
/// last line whose timestamp has been reached; the first line during the
/// lead-in before the first timestamp.
#[must_use]
pub fn current_line_index(lines: &[LyricLine], position_ms: f64) -> usize {
    if lines.is_empty() {
        return 0;
    }

    lines
        .iter()
        .rposition(|line| {
            line.timestamp_ms
                .is_some_and(|timestamp| f64::from(timestamp) <= position_ms)
        })
        .unwrap_or(0)
}

/// The 4-line audience window around `current`: rows
/// `[current-1, current, current+1, current+2]` with the current line as
/// the second row. Out-of-range rows are `None` (rendered as blanks).
#[must_use]
pub fn lyric_window(lines: &[LyricLine], current: usize) -> [Option<&LyricLine>; 4] {
    let at = |index: Option<usize>| index.and_then(|i| lines.get(i));

    [
        at(current.checked_sub(1)),
        at(Some(current)),
        at(current.checked_add(1)),
        at(current.checked_add(2)),
    ]
}

/// Moves the manual line anchor by `delta`, clamped to
/// `[0, line_count-1]` (no wrap-around); a no-op without lines.
#[must_use]
pub fn step_manual_index(index: usize, delta: isize, line_count: usize) -> usize {
    if line_count == 0 {
        return 0;
    }

    let next = if delta.is_negative() {
        index.saturating_sub(delta.unsigned_abs())
    } else {
        index.saturating_add(delta.unsigned_abs())
    };

    next.min(line_count - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataloading::songinfo::{
        SynchronizedLyricsType, TimestampFormat, Word, WordSynchronizedLine,
    };

    fn sylt(content: Vec<(u32, String)>) -> Lyrics {
        Lyrics::Synchronized {
            language: "eng".to_owned(),
            description: String::new(),
            timestamp_format: TimestampFormat::Ms,
            content_type: SynchronizedLyricsType::Lyrics,
            content,
        }
    }

    fn sylt_mpeg(content: Vec<(u32, String)>) -> Lyrics {
        Lyrics::Synchronized {
            language: "eng".to_owned(),
            description: String::new(),
            timestamp_format: TimestampFormat::Mpeg,
            content_type: SynchronizedLyricsType::Lyrics,
            content,
        }
    }

    fn uslt(text: &str) -> Lyrics {
        Lyrics::Unsynchronized {
            language: "eng".to_owned(),
            description: String::new(),
            text: text.to_owned(),
        }
    }

    fn word_synced(lines: Vec<WordSynchronizedLine>) -> Lyrics {
        Lyrics::WordSynchronized {
            language: "en".to_owned(),
            description: "lyricsfile".to_owned(),
            lines,
        }
    }

    fn word_line(start_ms: u32, text: &str, words: Vec<Word>) -> WordSynchronizedLine {
        WordSynchronizedLine {
            text: text.to_owned(),
            start_ms,
            end_ms: None,
            words,
        }
    }

    fn word(text: &str, start_ms: u32) -> Word {
        Word {
            text: text.to_owned(),
            start_ms,
            end_ms: None,
        }
    }

    fn line(timestamp_ms: Option<u32>, text: &str) -> LyricLine {
        LyricLine {
            timestamp_ms,
            end_ms: None,
            text: text.to_owned(),
            words: Vec::new(),
        }
    }

    fn word_span(text: &str, start_ms: u32, end_ms: Option<u32>) -> WordSpan {
        WordSpan {
            text: text.to_owned(),
            start_ms,
            end_ms,
        }
    }

    /// Matrix assertions for `resolve_lyrics_mode`.
    fn resolves_to(
        show: bool,
        autoscroll: bool,
        word_emphasis: bool,
        lyrics: Option<&Lyrics>,
        position: Option<f64>,
        expected: LyricsViewMode,
    ) {
        assert_eq!(
            resolve_lyrics_mode(show, autoscroll, word_emphasis, lyrics, position),
            expected,
            "for ({show}, {autoscroll}, {word_emphasis}, {lyrics:?}, {position:?})"
        );
    }

    /// The full resolution matrix: the toggle gates everything, SYLT needs
    /// autoscroll AND a live position for auto mode, USLT is always manual
    /// and empty lyrics count as none.
    #[test]
    fn resolve_lyrics_mode_matrix() {
        let sylt = sylt(vec![(0, "one".to_owned())]);
        let uslt = uslt("one\ntwo");

        resolves_to(
            false,
            true,
            true,
            Some(&sylt),
            Some(10.0),
            LyricsViewMode::Off,
        );
        resolves_to(false, false, true, None, None, LyricsViewMode::Off);
        resolves_to(true, true, true, None, Some(10.0), LyricsViewMode::Off);
        resolves_to(
            true,
            true,
            true,
            Some(&sylt),
            Some(10.0),
            LyricsViewMode::SynchronizedAuto,
        );
        resolves_to(
            true,
            true,
            true,
            Some(&sylt),
            None,
            LyricsViewMode::SynchronizedManual,
        );
        resolves_to(
            true,
            false,
            true,
            Some(&sylt),
            Some(10.0),
            LyricsViewMode::SynchronizedManual,
        );
        resolves_to(
            true,
            true,
            true,
            Some(&uslt),
            Some(10.0),
            LyricsViewMode::UnsynchronizedManual,
        );
        resolves_to(
            true,
            false,
            true,
            Some(&uslt),
            None,
            LyricsViewMode::UnsynchronizedManual,
        );
    }

    /// Empty SYLT content, blank USLT text and empty word-synced lines
    /// count as "no lyrics".
    #[test]
    fn resolve_lyrics_mode_treats_empty_lyrics_as_none() {
        let empty_sylt = sylt(Vec::new());
        let blank_uslt = uslt("  \n  ");
        let empty_word = word_synced(Vec::new());

        assert_eq!(
            resolve_lyrics_mode(true, true, true, Some(&empty_sylt), Some(1.0)),
            LyricsViewMode::Off
        );
        assert_eq!(
            resolve_lyrics_mode(true, true, true, Some(&blank_uslt), Some(1.0)),
            LyricsViewMode::Off
        );
        assert_eq!(
            resolve_lyrics_mode(true, true, true, Some(&empty_word), Some(1.0)),
            LyricsViewMode::Off
        );
    }

    /// Word-synced lyrics resolve to the word modes mirroring SYLT.
    #[test]
    fn resolve_lyrics_mode_word_matrix() {
        let words = word_synced(vec![word_line(1000, "one", vec![word("one", 1000)])]);

        resolves_to(
            true,
            true,
            true,
            Some(&words),
            Some(1.0),
            LyricsViewMode::WordSynchronizedAuto,
        );
        resolves_to(
            true,
            true,
            true,
            Some(&words),
            None,
            LyricsViewMode::WordSynchronizedManual,
        );
        resolves_to(
            true,
            false,
            true,
            Some(&words),
            Some(1.0),
            LyricsViewMode::WordSynchronizedManual,
        );
        resolves_to(
            false,
            true,
            true,
            Some(&words),
            Some(1.0),
            LyricsViewMode::Off,
        );
    }

    /// With the word-emphasis toggle off, word-synced lyrics fall back to
    /// the line-synced modes (the lines carry their own `start_ms`), while
    /// SYLT and USLT sources stay unaffected by the toggle.
    #[test]
    fn resolve_lyrics_mode_word_emphasis_falls_back_to_line_sync() {
        let words = word_synced(vec![word_line(1000, "one", vec![word("one", 1000)])]);
        let sylt = sylt(vec![(0, "one".to_owned())]);
        let uslt = uslt("one\ntwo");

        resolves_to(
            true,
            true,
            false,
            Some(&words),
            Some(1.0),
            LyricsViewMode::SynchronizedAuto,
        );
        resolves_to(
            true,
            true,
            false,
            Some(&words),
            None,
            LyricsViewMode::SynchronizedManual,
        );
        resolves_to(
            true,
            false,
            false,
            Some(&words),
            Some(1.0),
            LyricsViewMode::SynchronizedManual,
        );
        resolves_to(
            true,
            true,
            false,
            Some(&sylt),
            Some(1.0),
            LyricsViewMode::SynchronizedAuto,
        );
        resolves_to(
            true,
            true,
            false,
            Some(&uslt),
            Some(1.0),
            LyricsViewMode::UnsynchronizedManual,
        );
    }

    /// A line with timing but no words, for break tests.
    fn timed(start_ms: u32, end_ms: Option<u32>, text: &str) -> LyricLine {
        LyricLine {
            timestamp_ms: Some(start_ms),
            end_ms,
            text: text.to_owned(),
            words: Vec::new(),
        }
    }

    /// Note-only lines (instrumental markers) are recognized regardless of
    /// surrounding whitespace; mixed text and empty lines are not.
    #[test]
    fn instrumental_marker_detection() {
        assert!(is_instrumental_marker("\u{266A}"));
        assert!(is_instrumental_marker(" \u{266A} \u{266B} "));
        assert!(!is_instrumental_marker("\u{266A} Yeah"));
        assert!(!is_instrumental_marker(""));
        assert!(!is_instrumental_marker("Yeah"));
    }

    /// Normalization turns note-only lines into the canonical three-note
    /// motif and drops their word timing.
    #[test]
    fn normalize_maps_instrumental_markers() {
        let lyrics = word_synced(vec![word_line(
            1000,
            "\u{266A}",
            vec![word("\u{266A}", 1000)],
        )]);

        assert_eq!(
            normalize_lyrics(&lyrics),
            vec![timed(1000, None, INSTRUMENTAL_NOTES_TEXT)]
        );
    }

    /// A long silence after a line's vocals is an instrumental break: the
    /// marker is spliced in as the current line while the position is
    /// inside the break, and nothing is inserted while the line is still
    /// sung or once the next line has started.
    #[test]
    fn instrumental_break_is_inserted_inside_long_gaps() {
        let lines = vec![
            timed(0, Some(3_000), "first"),
            timed(20_000, Some(22_000), "second"),
        ];

        assert_eq!(instrumental_break_after(&lines, 2_000.0), None);
        assert_eq!(instrumental_break_after(&lines, 10_000.0), Some((0, 3_000)));
        assert_eq!(instrumental_break_after(&lines, 25_000.0), None);

        let (shown, current) = insert_instrumental_break(lines.clone(), 0, 10_000.0);
        assert_eq!(shown.len(), 3);
        assert_eq!(current, 1);
        assert_eq!(
            shown[1],
            timed(3_000, Some(20_000), INSTRUMENTAL_NOTES_TEXT)
        );
        assert_eq!(shown[0].text, "first");
        assert_eq!(shown[2].text, "second");

        let (kept, index) = insert_instrumental_break(lines, 0, 2_000.0);
        assert_eq!(kept.len(), 2);
        assert_eq!(index, 0);
    }

    /// Lines without end times (LRC, SYLT) count a break only after a
    /// nominal vocal duration, and closely spaced lines never break.
    #[test]
    fn instrumental_break_without_end_times() {
        let spaced = vec![timed(0, None, "first"), timed(20_000, None, "second")];
        assert_eq!(instrumental_break_after(&spaced, 3_000.0), None);
        assert_eq!(
            instrumental_break_after(&spaced, 5_000.0),
            Some((0, NOMINAL_LINE_DURATION_MS))
        );

        let close = vec![timed(0, None, "first"), timed(5_000, None, "second")];
        assert_eq!(instrumental_break_after(&close, 4_500.0), None);
    }

    /// The word-sync offset moves in fixed steps and clamps at both ends
    /// of its range.
    #[test]
    fn word_sync_offset_steps_and_clamps() {
        assert_eq!(step_word_sync_offset(0, WORD_SYNC_OFFSET_STEP_MS), 100);
        assert_eq!(step_word_sync_offset(300, -WORD_SYNC_OFFSET_STEP_MS), 200);
        assert_eq!(
            step_word_sync_offset(1_950, WORD_SYNC_OFFSET_STEP_MS),
            WORD_SYNC_OFFSET_LIMIT_MS
        );
        assert_eq!(
            step_word_sync_offset(-1_950, -WORD_SYNC_OFFSET_STEP_MS),
            -WORD_SYNC_OFFSET_LIMIT_MS
        );
    }

    /// A positive word-sync offset delays word-synced lyrics, a negative
    /// one advances them, and other lyric sources ignore the offset.
    #[test]
    fn word_sync_position_applies_offset_only_to_word_synced() {
        let words = word_synced(vec![word_line(1000, "one", vec![word("one", 1000)])]);
        let sylt = sylt(vec![(0, "one".to_owned())]);

        assert_eq!(word_sync_position_ms(5_000.0, Some(&words), 200), 4_800.0);
        assert_eq!(word_sync_position_ms(5_000.0, Some(&words), -200), 5_200.0);
        assert_eq!(word_sync_position_ms(5_000.0, Some(&words), 0), 5_000.0);
        assert_eq!(word_sync_position_ms(5_000.0, Some(&sylt), 200), 5_000.0);
        assert_eq!(word_sync_position_ms(5_000.0, None, 200), 5_000.0);
    }

    /// Word-synced normalization sorts lines and each line's words stably
    /// by start time, keeps words as parsed and leaves wordless lines with
    /// empty spans.
    #[test]
    fn normalize_word_synced_sorts_lines_and_words() {
        let lyrics = word_synced(vec![
            word_line(5000, "second", vec![word("sec", 5200), word("ond", 5100)]),
            word_line(1000, "first", Vec::new()),
            word_line(
                5000,
                "also second",
                vec![word("also", 5000), word("second", 5400)],
            ),
        ]);

        let lines = normalize_lyrics(&lyrics);

        assert_eq!(
            lines,
            vec![
                LyricLine {
                    timestamp_ms: Some(1000),
                    end_ms: None,
                    text: "first".to_owned(),
                    words: Vec::new(),
                },
                LyricLine {
                    timestamp_ms: Some(5000),
                    end_ms: None,
                    text: "second".to_owned(),
                    words: vec![word_span("ond", 5100, None), word_span("sec", 5200, None),],
                },
                LyricLine {
                    timestamp_ms: Some(5000),
                    end_ms: None,
                    text: "also second".to_owned(),
                    words: vec![
                        word_span("also", 5000, None),
                        word_span("second", 5400, None),
                    ],
                },
            ]
        );
    }

    /// Existing line/plain normalization yields no word spans.
    #[test]
    fn normalize_non_word_sources_have_no_words() {
        let lines = normalize_lyrics(&sylt(vec![(0, "one".to_owned())]));
        assert_eq!(lines[0].words, Vec::new());

        let lines = normalize_lyrics(&uslt("one"));
        assert_eq!(lines[0].words, Vec::new());
    }

    /// SYLT normalization sorts by timestamp, drops whitespace-only
    /// entries, trims the kept ones and keeps equal timestamps in order.
    #[test]
    fn normalize_sylt_sorts_and_drops() {
        let lyrics = sylt(vec![
            (20_000, "  second  ".to_owned()),
            (0, "first".to_owned()),
            (10_000, "   ".to_owned()),
            (0, "also first".to_owned()),
        ]);

        let lines = normalize_lyrics(&lyrics);

        assert_eq!(
            lines,
            vec![
                line(Some(0), "first"),
                line(Some(0), "also first"),
                line(Some(20_000), "second"),
            ]
        );
    }

    /// MPEG-frame timestamps convert to milliseconds (× 26.12).
    #[test]
    fn normalize_sylt_converts_mpeg_frames() {
        let lines = normalize_lyrics(&sylt_mpeg(vec![(0, "a".to_owned()), (100, "b".to_owned())]));

        assert_eq!(lines, vec![line(Some(0), "a"), line(Some(2612), "b")]);
    }

    /// USLT normalization splits on newlines, trims and drops blank lines.
    #[test]
    fn normalize_uslt_splits_trims_and_drops() {
        let lines = normalize_lyrics(&uslt(" first \r\n\r\nsecond\n\n  third  "));

        assert_eq!(
            lines,
            vec![
                line(None, "first"),
                line(None, "second"),
                line(None, "third"),
            ]
        );
    }

    /// The current line follows the playback position: first line during
    /// the lead-in, last reached line mid-song, last line past the end, and
    /// a backward seek simply re-derives a smaller index.
    #[test]
    fn current_line_index_follows_position() {
        let lines = normalize_lyrics(&sylt(vec![
            (1_000, "one".to_owned()),
            (2_000, "two".to_owned()),
            (3_000, "three".to_owned()),
        ]));

        assert_eq!(current_line_index(&lines, -50.0), 0);
        assert_eq!(current_line_index(&lines, 999.0), 0);
        assert_eq!(current_line_index(&lines, 1_000.0), 0);
        assert_eq!(current_line_index(&lines, 2_500.0), 1);
        assert_eq!(current_line_index(&lines, 10_000.0), 2);
        assert_eq!(current_line_index(&lines, 2_000.0), 1);
        assert_eq!(current_line_index(&[], 1_000.0), 0);
    }

    /// The window always holds four rows with the current line second;
    /// out-of-range rows are blank.
    #[test]
    fn lyric_window_places_current_second() {
        let lines = normalize_lyrics(&uslt("one\ntwo\nthree\nfour\nfive"));

        let head = lyric_window(&lines, 0);
        assert_eq!(head[0], None);
        assert_eq!(head[1], Some(&lines[0]));
        assert_eq!(head[2], Some(&lines[1]));
        assert_eq!(head[3], Some(&lines[2]));

        let mid = lyric_window(&lines, 2);
        assert_eq!(mid[0], Some(&lines[1]));
        assert_eq!(mid[1], Some(&lines[2]));
        assert_eq!(mid[2], Some(&lines[3]));
        assert_eq!(mid[3], Some(&lines[4]));

        let tail = lyric_window(&lines, 4);
        assert_eq!(tail[0], Some(&lines[3]));
        assert_eq!(tail[1], Some(&lines[4]));
        assert_eq!(tail[2], None);
        assert_eq!(tail[3], None);
    }

    /// Manual stepping clamps at both edges and never wraps around; it is
    /// a no-op without lines.
    #[test]
    fn manual_stepping_clamps() {
        assert_eq!(step_manual_index(0, -1, 10), 0);
        assert_eq!(step_manual_index(0, 1, 10), 1);
        assert_eq!(step_manual_index(5, -2, 10), 3);
        assert_eq!(step_manual_index(8, 4, 10), 9);
        assert_eq!(step_manual_index(9, 1, 10), 9);
        assert_eq!(step_manual_index(3, 0, 10), 3);
        assert_eq!(step_manual_index(3, 1, 0), 0);
        assert_eq!(step_manual_index(3, -9, 1), 0);
    }
}
