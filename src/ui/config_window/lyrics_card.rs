//! The "Lyrics" card in the right rail: the audience display toggle, the
//! SYLT autoscroll toggle, the word-synced emphasis toggle,
//! availability/sync status and the manual step controls for the 4-line
//! lyric view.

use crate::dataloading::lyrics::{
    LyricLine, LyricsViewMode, WORD_SYNC_OFFSET_LIMIT_MS, WORD_SYNC_OFFSET_STEP_MS,
    current_line_index, normalize_lyrics, word_sync_position_ms,
};
use crate::dataloading::songinfo::Lyrics;
use crate::ui::config_window::source_tag_right;
use crate::ui::theme::{self, text_size};
use crate::ui::widgets::kbd;
use crate::ui::widgets::{dot, heading, icon_muted, material_symbol_sized};
use crate::{DanceInterpreter, Message, SongWindowMessage};
use iced::font::Weight;
use iced::widget::{Button, button, column as col, container, row, text, toggler};
use iced::{Alignment, Element, Length, Theme};

pub fn build(dance_interpreter: &DanceInterpreter) -> Element<'_, Message> {
    let song_window = &dance_interpreter.song_window;
    let (mode, lyrics) = dance_interpreter.lyrics_mode();
    let lines = lyrics.map_or_else(Vec::new, normalize_lyrics);

    let state_tag = match mode {
        LyricsViewMode::Off if !song_window.enable_lyrics => "OFF",
        LyricsViewMode::Off => "NONE",
        LyricsViewMode::SynchronizedAuto => "AUTO",
        LyricsViewMode::SynchronizedManual => "SYLT",
        LyricsViewMode::UnsynchronizedManual => "USLT",
        LyricsViewMode::WordSynchronizedAuto | LyricsViewMode::WordSynchronizedManual => "WORD",
    };

    let header = row![
        icon_muted("lyrics", text_size::ICON_SM),
        heading("Lyrics", text_size::PANEL_TITLE, Weight::Semibold)
            .style(theme::text_style(|tk| tk.text)),
        source_tag_right(state_tag),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let word_fallback = matches!(lyrics, Some(Lyrics::WordSynchronized { .. }))
        && matches!(
            mode,
            LyricsViewMode::SynchronizedAuto | LyricsViewMode::SynchronizedManual
        );
    let status = status_card(availability_label(lyrics), mode, word_fallback);

    let mut body = col![header, status].spacing(12);

    body = body.push(toggle_row(
        "Show lyrics",
        "Display in the song window",
        song_window.enable_lyrics,
        SongWindowMessage::SetLyricsVisible,
    ));

    body = body.push(toggle_row(
        "SYLT autoscroll",
        "Follow Traktor playback",
        song_window.enable_lyric_autoscroll,
        SongWindowMessage::SetLyricsAutoscroll,
    ));

    body = body.push(toggle_row(
        "Word-synced emphasis",
        "Karaoke word highlight; off shows line sync",
        song_window.enable_lyric_word_emphasis,
        SongWindowMessage::SetLyricsWordEmphasis,
    ));

    body = body.push(offset_controls(song_window.lyrics_word_sync_offset_ms));

    body = body.push(step_controls(
        mode,
        &lines,
        song_window.lyrics_manual_index,
        dance_interpreter
            .data_provider
            .get_playback_position_ms()
            .map(|ms| word_sync_position_ms(ms, lyrics, song_window.lyrics_word_sync_offset_ms)),
    ));

    container(body)
        .padding(15)
        .width(Length::Fill)
        .style(theme::card)
        .into()
}

/// Availability summary of the current item's lyrics, ignoring the show
/// toggle (the chip communicates availability even while lyrics are off).
fn availability_label(lyrics: Option<&Lyrics>) -> &'static str {
    match lyrics {
        Some(Lyrics::WordSynchronized { lines, .. }) if !lines.is_empty() => "WORD",
        Some(Lyrics::Synchronized { content, .. }) if !content.is_empty() => "SYLT",
        Some(Lyrics::Unsynchronized { text, .. }) if !text.trim().is_empty() => "USLT",
        _ => "No lyrics",
    }
}

/// LED + availability and resolved-mode summary, like the Traktor card's
/// connection card.
fn status_card<'a>(
    availability: &'static str,
    mode: LyricsViewMode,
    word_fallback: bool,
) -> Element<'a, Message> {
    let active = mode != LyricsViewMode::Off;

    let detail = if availability == "No lyrics" {
        "This song has none".to_owned()
    } else {
        match mode {
            LyricsViewMode::Off => format!("{availability} \u{B7} hidden"),
            LyricsViewMode::SynchronizedAuto => {
                if word_fallback {
                    "WORD \u{B7} line-synced to Traktor".to_owned()
                } else {
                    format!("{availability} \u{B7} synced to Traktor")
                }
            }
            LyricsViewMode::SynchronizedManual | LyricsViewMode::UnsynchronizedManual => {
                if word_fallback {
                    "WORD \u{B7} line-synced manual scroll".to_owned()
                } else {
                    format!("{availability} \u{B7} manual scroll")
                }
            }
            LyricsViewMode::WordSynchronizedAuto => {
                "word-synced \u{B7} synced to Traktor".to_owned()
            }
            LyricsViewMode::WordSynchronizedManual => "word-synced \u{B7} manual scroll".to_owned(),
        }
    };

    let status_row = row![
        dot(8.0, move |t| {
            let tk = theme::Tokens::of(t);
            if active { tk.led_connected } else { tk.led_off }
        }),
        text(detail)
            .size(text_size::SMALL)
            .style(theme::text_style(|tk| tk.text_soft)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    container(status_row)
        .padding(10)
        .width(Length::Fill)
        .style(|t: &Theme| theme::inset_card(t))
        .into()
}

/// A labelled toggle row in the card's style (label + muted caption left,
/// toggler right).
fn toggle_row<'a>(
    label: &'static str,
    caption: &'static str,
    checked: bool,
    on_toggle: fn(bool) -> SongWindowMessage,
) -> Element<'a, Message> {
    row![
        col![
            text(label)
                .size(text_size::CAPTION)
                .font(theme::body_font(Weight::Medium))
                .style(theme::text_style(|tk| tk.text)),
            text(caption)
                .size(text_size::TINY)
                .style(theme::text_style(|tk| tk.muted)),
        ]
        .spacing(3)
        .width(Length::Fill),
        toggler(checked)
            .on_toggle(move |state| Message::SongWindow(on_toggle(state)))
            .style(theme::toggler_style)
            .width(Length::Shrink),
    ]
    .align_y(Alignment::Center)
    .into()
}

/// Prev/next-line buttons plus the current-line readout (`Line 12 / 34`).
/// Disabled while auto sync drives the highlight — the operator toggles
/// autoscroll off to take over.
fn step_controls<'a>(
    mode: LyricsViewMode,
    lines: &[LyricLine],
    manual_index: usize,
    playback_position_ms: Option<f64>,
) -> Element<'a, Message> {
    let manual = matches!(
        mode,
        LyricsViewMode::SynchronizedManual
            | LyricsViewMode::UnsynchronizedManual
            | LyricsViewMode::WordSynchronizedManual
    ) && !lines.is_empty();

    let current = if matches!(
        mode,
        LyricsViewMode::SynchronizedAuto | LyricsViewMode::WordSynchronizedAuto
    ) {
        current_line_index(lines, playback_position_ms.unwrap_or(0.0))
    } else {
        manual_index.min(lines.len().saturating_sub(1))
    };

    let readout = if lines.is_empty() {
        "No lines".to_owned()
    } else {
        format!("Line {}/{}", current + 1, lines.len())
    };

    let prev = manual.then(|| Message::SongWindow(SongWindowMessage::LyricsStepBy(-1)));
    let next = manual.then(|| Message::SongWindow(SongWindowMessage::LyricsStepBy(1)));

    row![
        col![
            text("Step lines")
                .size(text_size::CAPTION)
                .font(theme::body_font(Weight::Medium))
                .style(theme::text_style(|tk| tk.text)),
            text(readout)
                .size(text_size::TINY)
                .style(theme::text_style(|tk| tk.muted)),
        ]
        .spacing(3)
        .width(Length::Fill),
        step_button("keyboard_arrow_up", prev),
        step_button("keyboard_arrow_down", next),
        kbd("\u{2191}", theme::kbd_style),
        kbd("\u{2193}", theme::kbd_style),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .into()
}

/// Icon-only step button; without a message it renders disabled.
fn step_button(icon: &str, message: Option<Message>) -> Button<'_, Message> {
    let mut step = button(material_symbol_sized(icon, false, text_size::ICON))
        .padding([5, 9])
        .style(theme::btn_ghost);

    if let Some(message) = message {
        step = step.on_press(message);
    }

    step
}

/// Word-sync offset stepper: −/reset/+ buttons with a seconds readout.
/// Positive values delay word-synced lyrics, negative ones advance them;
/// the step and range come from `dataloading::lyrics`.
fn offset_controls<'a>(offset_ms: i32) -> Element<'a, Message> {
    let readout = if offset_ms == 0 {
        "0.0 s".to_owned()
    } else {
        format!("{:+.1} s", f64::from(offset_ms) / 1000.0)
    };

    let at_min = offset_ms <= -WORD_SYNC_OFFSET_LIMIT_MS;
    let at_max = offset_ms >= WORD_SYNC_OFFSET_LIMIT_MS;

    row![
        col![
            text("Word sync offset")
                .size(text_size::CAPTION)
                .font(theme::body_font(Weight::Medium))
                .style(theme::text_style(|tk| tk.text)),
            text(readout)
                .size(text_size::TINY)
                .style(theme::text_style(|tk| tk.muted)),
        ]
        .spacing(3)
        .width(Length::Fill),
        step_button(
            "remove",
            (!at_min).then(|| {
                Message::SongWindow(SongWindowMessage::LyricsWordSyncOffsetBy(
                    -WORD_SYNC_OFFSET_STEP_MS,
                ))
            }),
        ),
        step_button(
            "restart_alt",
            (offset_ms != 0)
                .then(|| Message::SongWindow(SongWindowMessage::LyricsWordSyncOffsetReset)),
        ),
        step_button(
            "add",
            (!at_max).then(|| {
                Message::SongWindow(SongWindowMessage::LyricsWordSyncOffsetBy(
                    WORD_SYNC_OFFSET_STEP_MS,
                ))
            }),
        ),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .into()
}
