//! The audience-facing song window: a huge dance headline,
//! the song block with cover art and a "UP NEXT" hint
//! in the bottom-right corner.
//!
//! The backdrop color is selectable in the settings dialog ("Backdrop"); a
//! blank display (`ItemSource::Blank`) shows the same backdrop color.

use crate::Window;
use crate::dataloading::lyrics::{
    LyricLine, LyricsViewMode, current_line_index, fit_font_size, lyric_window, normalize_lyrics,
    resolve_lyrics_mode, word_sync_position_ms,
};
use crate::ui::theme::{body_font, head_font, pad4};
use crate::ui::widgets::EllipsisText;
use crate::{DanceInterpreter, Message};
use iced::advanced::text::{Shaping, Wrapping};
use iced::alignment::{Horizontal, Vertical};
use iced::font::Weight;
use iced::widget::space::horizontal;
use iced::widget::text::LineHeight;
use iced::widget::{Text, column as col, container, image, row, stack};
use iced::{ContentFit, Element, Length, color, window};
use strum::VariantArray;

mod colors {
    use iced::color;
    pub const TEXT_COLOR: iced::Color = color!(0xE3, 0xED, 0xDA);
    pub const ARTIST_COLOR: iced::Color = color!(0xA9, 0xB6, 0x9F);
    pub const MUTED_COLOR: iced::Color = color!(0x9A, 0xA9, 0x91);
    pub const NEXT_DANCE_COLOR: iced::Color = color!(0xC5, 0xD0, 0xBC);
    pub const LYRICS_DIMMED_ALPHA: f32 = 0.45;
    /// Alpha for words in the current karaoke line that have not been
    /// reached yet: between `LYRICS_DIMMED_ALPHA` and fully opaque.
    pub const LYRICS_WORD_PENDING_ALPHA: f32 = 0.65;
    /// Colour of the words in the current karaoke line that have been
    /// reached: `TEXT_COLOR` warmed towards gold so sung and pending words
    /// differ in hue, not only in alpha (every audience backdrop is dark).
    pub const LYRICS_WORD_SUNG_COLOR: iced::Color = color!(0xF6, 0xD4, 0x92);
    pub const DIMMED_TEXT: iced::Color = iced::Color {
        a: LYRICS_DIMMED_ALPHA,
        ..TEXT_COLOR
    };
    pub const LYRICS_WORD_PENDING_TEXT: iced::Color = iced::Color {
        a: LYRICS_WORD_PENDING_ALPHA,
        ..TEXT_COLOR
    };
}

/// Backdrop colors for the audience window (settings dialog, not persisted).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, VariantArray)]
pub enum Backdrop {
    #[default]
    Black,
    DarkGray,
    Gray,
    DarkRed,
    DarkOrange,
    DarkMagenta,
    DarkPurple,
    DarkBlue,
    DarkCyan,
    DarkGreen,
}

impl Backdrop {
    pub const fn color(self) -> iced::Color {
        self.entry().1
    }

    pub const fn label(self) -> &'static str {
        self.entry().0
    }

    const fn entry(self) -> (&'static str, iced::Color) {
        match self {
            Self::Black => ("Black", iced::Color::BLACK),
            // Neutral grays (equal channels, no green cast).
            Self::DarkGray => ("Dark gray", color!(0x1F, 0x1F, 0x1F)),
            Self::Gray => ("Gray", color!(0x3D, 0x3D, 0x3D)),
            Self::DarkRed => ("Dark red", color!(0x3A, 0x15, 0x12)),
            Self::DarkOrange => ("Dark orange", color!(0x3A, 0x24, 0x10)),
            Self::DarkMagenta => ("Dark magenta", color!(0x32, 0x10, 0x2B)),
            Self::DarkPurple => ("Dark purple", color!(0x23, 0x15, 0x33)),
            Self::DarkBlue => ("Dark blue", color!(0x10, 0x1A, 0x2E)),
            Self::DarkCyan => ("Dark cyan", color!(0x0C, 0x28, 0x2A)),
            Self::DarkGreen => ("Dark green", color!(0x0F, 0x2A, 0x1A)),
        }
    }
}

impl std::fmt::Display for Backdrop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.entry().0)
    }
}

#[allow(clippy::struct_excessive_bools)]
pub struct SongWindow {
    pub id: window::Id,
    pub closed: bool,
    pub size: iced::Size,

    pub enable_image: bool,
    pub enable_next_dance: bool,
    pub scale: f32,
    pub backdrop: Backdrop,

    /// Lyrics display (session-only): audience lyrics are opt-in.
    pub enable_lyrics: bool,
    /// SYLT autoscroll: auto-advance the highlight from the live Traktor
    /// position; manual scroll otherwise.
    pub enable_lyric_autoscroll: bool,
    /// Word-synced emphasis: karaoke per-word highlight in the current
    /// line; off falls back to plain line-synced rendering.
    pub enable_lyric_word_emphasis: bool,
    /// Operator offset for word-synced lyrics in milliseconds: positive
    /// delays them, negative advances them (session-only).
    pub lyrics_word_sync_offset_ms: i32,
    /// Manual line anchor; resets on item change.
    pub lyrics_manual_index: usize,
    /// Last auto-driven current line; the manual anchor takes it over when
    /// auto sync drops out (Traktor loss, autoscroll switched off).
    pub lyrics_auto_index: Option<usize>,
    /// Identity of the item the lyric anchors refer to.
    pub lyrics_item_key: Option<String>,
}

impl Window for SongWindow {
    fn new(id: window::Id) -> Self {
        Self {
            id,
            closed: false,
            size: iced::Size::default(),

            enable_image: true,
            enable_next_dance: true,
            scale: 1.0,
            backdrop: Backdrop::default(),

            enable_lyrics: false,
            enable_lyric_autoscroll: true,
            enable_lyric_word_emphasis: true,
            lyrics_word_sync_offset_ms: 0,
            lyrics_manual_index: 0,
            lyrics_auto_index: None,
            lyrics_item_key: None,
        }
    }

    fn on_resize(&mut self, size: iced::Size) {
        self.size = size;
    }

    fn on_close(&mut self) {
        self.closed = true;
    }

    fn is_closed(&self) -> bool {
        self.closed
    }
}

impl SongWindow {
    #[allow(clippy::too_many_lines)]
    pub fn view<'a>(&self, state: &'a DanceInterpreter) -> Element<'a, Message> {
        let backdrop_color = self.backdrop.color();

        let Some(displayable_data) = state.data_provider.get_current_displayable_data() else {
            // Blank display: just the backdrop, nothing else.
            return container(horizontal())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(move |_| container::Style::default().background(backdrop_color))
                .into();
        };

        let h = self.size.height;
        let w = self.size.width;
        let scale = self.scale;

        // Type scale (docs/src/audience.css, slightly bumped for legibility).
        let dance_size = h / 8.0 * scale;
        let title_size = h / 20.0 * scale;
        let artist_size = h / 28.0 * scale;
        let next_label_size = h / 34.0 * scale;
        let next_dance_size = h / 24.0 * scale;

        // Proportional paddings / gaps.
        let pad_top = h * 0.08;
        let pad_side = w * 0.07;
        let pad_bottom = h * 0.16;
        let song_gap = h / 33.3; // 3vh
        let song_margin = h / 16.7; // 6vh
        let cover_size = h / 9.1; // 11vh
        let next_pad_bottom = h * 0.06;

        // Song block: cover art beside title/artist. Statics have no sublines.
        let has_song_info = !displayable_data.subline_upper.is_empty()
            || !displayable_data.subline_lower.is_empty();

        // Lyrics presentation for this item, when enabled and available.
        let presentation = self.lyrics_presentation(state);

        let center_overlay = if let Some(presentation) = &presentation {
            // Compact header at the top — the dance headline slightly
            // smaller above a smaller song block — with the 4-line lyrics
            // view centered where the song block normally sits. The
            // "UP NEXT" corner hint stays unchanged.
            let compact_dance_size = h / 10.0 * scale;
            let compact_title_size = h / 26.0 * scale;
            let compact_artist_size = h / 34.0 * scale;
            let compact_cover_size = h / 14.0;
            let header_gap = h / 45.0;

            let dance_text = Text::new(displayable_data.headline)
                .size(compact_dance_size)
                .font(head_font(Weight::Medium))
                .line_height(LineHeight::Relative(1.15))
                .color(colors::TEXT_COLOR)
                .width(Length::Fill)
                .align_x(Horizontal::Center)
                .shaping(Shaping::Advanced);

            let mut header = col![dance_text]
                .spacing(header_gap)
                .align_x(Horizontal::Center);

            if has_song_info {
                let text_block = col![
                    Text::new(displayable_data.subline_upper)
                        .size(compact_title_size)
                        .font(head_font(Weight::Medium))
                        .color(colors::TEXT_COLOR)
                        .shaping(Shaping::Advanced),
                    Text::new(displayable_data.subline_lower)
                        .size(compact_artist_size)
                        .font(body_font(Weight::Normal))
                        .color(colors::ARTIST_COLOR)
                        .shaping(Shaping::Advanced),
                ]
                .spacing(h / 90.0)
                .align_x(Horizontal::Left);

                let cover_handle = if self.enable_image {
                    displayable_data.subline_image.as_ref()
                } else {
                    None
                };

                let song_block = if let Some(image_handle) = cover_handle {
                    let cover = image(image_handle)
                        .content_fit(ContentFit::Contain)
                        .width(Length::Fixed(compact_cover_size))
                        .height(Length::Fixed(compact_cover_size));

                    row![cover, text_block]
                        .spacing(song_gap)
                        .align_y(Vertical::Center)
                } else {
                    row![text_block]
                };

                header = header.push(song_block);
            }

            let lyrics_area = self.lyrics_block(
                &presentation.lines,
                presentation.current,
                presentation.mode,
                presentation.position_ms,
                w,
                h,
            );

            let body = col![header, lyrics_area]
                .spacing(h / 30.0)
                .width(Length::Fill)
                .height(Length::Fill);

            container(body)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(pad4(pad_top, pad_side, pad_bottom, pad_side))
                .align_x(Horizontal::Center)
        } else {
            // Huge dance headline.
            let dance_text = Text::new(displayable_data.headline)
                .size(dance_size)
                .font(head_font(Weight::Medium))
                .line_height(LineHeight::Relative(1.15))
                .color(colors::TEXT_COLOR)
                .width(Length::Fill)
                .align_x(Horizontal::Center)
                .shaping(Shaping::Advanced);

            let mut center = col![dance_text]
                .spacing(song_margin)
                .align_x(Horizontal::Center);

            if has_song_info {
                let text_block = col![
                    Text::new(displayable_data.subline_upper)
                        .size(title_size)
                        .font(head_font(Weight::Medium))
                        .color(colors::TEXT_COLOR)
                        .shaping(Shaping::Advanced),
                    Text::new(displayable_data.subline_lower)
                        .size(artist_size)
                        .font(body_font(Weight::Normal))
                        .color(colors::ARTIST_COLOR)
                        .shaping(Shaping::Advanced),
                ]
                .spacing(h / 60.0)
                .align_x(Horizontal::Left);

                // Cover art only when enabled and an image is actually loaded;
                // thumbnails (often 16:9 YouTube stills) keep their original
                // aspect ratio: scale to fit, never crop.
                let cover_handle = if self.enable_image {
                    displayable_data.subline_image.as_ref()
                } else {
                    None
                };

                let song_block = if let Some(image_handle) = cover_handle {
                    let cover = image(image_handle)
                        .content_fit(ContentFit::Contain)
                        .width(Length::Fixed(cover_size))
                        .height(Length::Fixed(cover_size));

                    row![cover, text_block]
                        .spacing(song_gap)
                        .align_y(Vertical::Center)
                } else {
                    row![text_block]
                };

                center = center.push(song_block);
            }

            container(center)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(pad4(pad_top, pad_side, pad_bottom, pad_side))
                .align_x(Horizontal::Center)
                .align_y(Vertical::Center)
        };

        let mut layers = stack![center_overlay];

        // "UP NEXT" hint in the bottom-right corner.
        if self.enable_next_dance
            && let Some(next_displayable_data) = state.data_provider.get_next_displayable_data()
        {
            let next_block = col![
                Text::new("UP NEXT")
                    .size(next_label_size)
                    .font(head_font(Weight::Semibold))
                    .color(colors::MUTED_COLOR),
                Text::new(next_displayable_data.headline)
                    .size(next_dance_size)
                    .font(head_font(Weight::Medium))
                    .color(colors::NEXT_DANCE_COLOR)
                    .line_height(LineHeight::Relative(1.3))
                    .shaping(Shaping::Advanced),
            ]
            .spacing(h / 60.0)
            .align_x(Horizontal::Right);

            layers = layers.push(
                container(row![horizontal(), next_block].width(Length::Fill))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(pad4(0.0, pad_side, next_pad_bottom, 0.0))
                    .align_y(Vertical::Bottom),
            );
        }

        container(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style::default().background(backdrop_color))
            .into()
    }

    /// Lyrics presentation data for the current item, when lyrics are
    /// shown: normalized lines plus the resolved current line (auto: from
    /// the live Traktor position; manual: the operator-controlled anchor).
    fn lyrics_presentation(&self, state: &DanceInterpreter) -> Option<LyricsPresentation> {
        if !self.enable_lyrics {
            return None;
        }

        let lyrics = state.data_provider.get_current_lyrics()?;
        // Word-synced lyrics follow the operator offset (REQ-015).
        let position_ms = state
            .data_provider
            .get_playback_position_ms()
            .map(|ms| word_sync_position_ms(ms, Some(lyrics), self.lyrics_word_sync_offset_ms));
        let mode = resolve_lyrics_mode(
            self.enable_lyrics,
            self.enable_lyric_autoscroll,
            self.enable_lyric_word_emphasis,
            Some(lyrics),
            position_ms.map(|ms| ms / 1000.0),
        );
        if mode == LyricsViewMode::Off {
            return None;
        }

        let lines = normalize_lyrics(lyrics);
        // Whitespace-only SYLT content normalizes to nothing: show the
        // normal song window instead of four blank rows.
        if lines.is_empty() {
            return None;
        }

        let current = match mode {
            LyricsViewMode::SynchronizedAuto | LyricsViewMode::WordSynchronizedAuto => {
                current_line_index(&lines, position_ms.unwrap_or(0.0))
            }
            _ => self.lyrics_manual_index.min(lines.len() - 1),
        };

        Some(LyricsPresentation {
            lines,
            current,
            mode,
            position_ms,
        })
    }

    /// The 4-line lyrics view: last, current, next and next+1 with the
    /// current line bright and the rest dimmed, centered in the space
    /// below the compact header. Overlong lines shrink and then ellipsize
    /// to keep one visual row per lyric line.
    ///
    /// Karaoke rendering (REQ-008): iced 0.14's `Rich` text widget supports
    /// per-span colours, but it has no ellipsis/truncation behaviour (it
    /// either wraps or overflows). To keep the single-row fit, the current
    /// row of `WordSynchronizedAuto` is therefore rendered as a row of
    /// per-word `Text` elements at the shared `row_size`, preserving the
    /// whitespace inside each word span; non-current rows and manual modes
    /// keep `EllipsisText` exactly as before.
    fn lyrics_block(
        &self,
        lines: &[LyricLine],
        current: usize,
        mode: LyricsViewMode,
        position_ms: Option<f64>,
        w: f32,
        h: f32,
    ) -> Element<'static, Message> {
        let scale = self.scale;
        let base_size = h / 18.0 * scale;
        let min_size = base_size * 0.6;
        let row_gap = h / 40.0;
        let max_width = (w * 0.86).max(0.0);

        let window = lyric_window(lines, current);

        // One size for all four rows (karaoke look): it scales with the
        // window and shrinks towards the minimum when a visible line is
        // long, so resizing keeps the rows in lockstep — the current line
        // can never end up smaller than the dimmed ones. EllipsisText then
        // guarantees the exact single-row fit per line.
        let row_size = window
            .iter()
            .map(|line| {
                line.map_or(base_size, |line| {
                    fit_font_size(&line.text, base_size, min_size, max_width)
                })
            })
            .fold(base_size, f32::min);

        let mut block = col![].spacing(row_gap).align_x(Horizontal::Center);

        for (row_index, line) in window.into_iter().enumerate() {
            let is_current = row_index == 1;

            // Out-of-range rows keep their height with a blank.
            let row: Element<'static, Message> = line.map_or_else(
                || {
                    Text::new(" ")
                        .size(row_size)
                        .font(body_font(Weight::Medium))
                        .color(colors::DIMMED_TEXT)
                        .width(Length::Fill)
                        .align_x(Horizontal::Center)
                        .into()
                },
                |line| {
                    if is_current
                        && mode == LyricsViewMode::WordSynchronizedAuto
                        && !line.words.is_empty()
                    {
                        let live_position = position_ms.unwrap_or(0.0);
                        let words: Vec<Element<'static, Message>> = line
                            .words
                            .iter()
                            .map(|word| {
                                let word_color = if f64::from(word.start_ms) <= live_position {
                                    colors::LYRICS_WORD_SUNG_COLOR
                                } else {
                                    colors::LYRICS_WORD_PENDING_TEXT
                                };

                                Text::new(word.text.clone())
                                    .size(row_size)
                                    .font(body_font(Weight::Medium))
                                    .shaping(Shaping::Advanced)
                                    .wrapping(Wrapping::None)
                                    .color(word_color)
                                    .into()
                            })
                            .collect();

                        row(words).spacing(0).align_y(Vertical::Center).into()
                    } else {
                        EllipsisText::new(line.text.clone())
                            .size(row_size)
                            .font(body_font(Weight::Medium))
                            .shaping(Shaping::Advanced)
                            .width(Length::Shrink)
                            .style(move |_| iced::widget::text::Style {
                                color: Some(if is_current {
                                    colors::TEXT_COLOR
                                } else {
                                    colors::DIMMED_TEXT
                                }),
                            })
                            .into()
                    }
                },
            );

            block = block.push(row);
        }

        container(block)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Horizontal::Center)
            .align_y(Vertical::Center)
            .into()
    }
}

/// Normalized lyrics ready to render for the current item.
struct LyricsPresentation {
    lines: Vec<LyricLine>,
    current: usize,
    mode: LyricsViewMode,
    position_ms: Option<f64>,
}
