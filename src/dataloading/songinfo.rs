use iced::widget::image;
use serde::Deserialize;
use strum::FromRepr;

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct SongInfo {
    pub track_number: u32,
    pub title: String,
    pub artist: String,
    pub dance: String,
    pub album_art: Option<image::Handle>,
    pub lyrics: Option<Lyrics>,
}

impl SongInfo {
    pub const fn new(
        track_number: u32,
        title: String,
        artist: String,
        dance: String,
        album_art: Option<image::Handle>,
        lyrics: Option<Lyrics>,
    ) -> Self {
        Self {
            track_number,
            title,
            artist,
            dance,
            album_art,
            lyrics,
        }
    }
}

#[derive(Deserialize, Debug, Clone, Ord, PartialOrd, Eq, PartialEq)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Lyrics {
    /// Synchronized lyrics (ID3 `SYLT`), one `(timestamp, text)` pair per line.
    Synchronized {
        language: String,
        description: String,
        timestamp_format: TimestampFormat,
        content_type: SynchronizedLyricsType,
        content: Vec<(u32, String)>,
    },

    /// Unsynchronized lyrics (ID3 `USLT`), plain text.
    Unsynchronized {
        language: String,
        description: String,
        text: String,
    },

    /// Word-synchronized lyrics (Lyricsfile 1.0 or embedded USLT Lyricsfile),
    /// one timed line with per-word timing per entry.
    WordSynchronized {
        language: String,
        description: String,
        lines: Vec<WordSynchronizedLine>,
    },
}

/// One timed lyric line of word-synchronized lyrics.
#[derive(Deserialize, Debug, Clone, Ord, PartialOrd, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WordSynchronizedLine {
    pub text: String,
    pub start_ms: u32,
    #[serde(default)]
    pub end_ms: Option<u32>,
    #[serde(default)]
    pub words: Vec<Word>,
}

/// One timed word/segment within a word-synchronized lyric line.
#[derive(Deserialize, Debug, Clone, Ord, PartialOrd, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Word {
    pub text: String,
    pub start_ms: u32,
    #[serde(default)]
    pub end_ms: Option<u32>,
}

impl From<id3::frame::SynchronisedLyrics> for Lyrics {
    fn from(value: id3::frame::SynchronisedLyrics) -> Self {
        Self::Synchronized {
            language: value.lang,
            description: value.description,
            timestamp_format: TimestampFormat::from(value.timestamp_format),
            content_type: SynchronizedLyricsType::from(value.content_type),
            content: value.content,
        }
    }
}

impl From<id3::frame::Lyrics> for Lyrics {
    fn from(value: id3::frame::Lyrics) -> Self {
        Self::Unsynchronized {
            language: value.lang,
            description: value.description,
            text: value.text,
        }
    }
}

/// The type of a synchronized lyric line.
#[derive(Deserialize, Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, FromRepr)]
#[repr(u8)]
#[serde(try_from = "u8")]
pub enum SynchronizedLyricsType {
    // Is other.
    Other = 0,
    // Is lyrics.
    Lyrics = 1,
    // Is text transcription.
    Transcription = 2,
    // Is movement/part name (e.g. "Adagio").
    PartName = 3,
    // Is events (e.g. "Don Quijote enters the stage").
    Event = 4,
    // Is chord (e.g. "Bb F Fsus").
    Chord = 5,
    // Is trivia/'pop up' information.
    Trivia = 6,
}

impl From<id3::frame::SynchronisedLyricsType> for SynchronizedLyricsType {
    fn from(value: id3::frame::SynchronisedLyricsType) -> Self {
        match value {
            id3::frame::SynchronisedLyricsType::Other => Self::Other,
            id3::frame::SynchronisedLyricsType::Lyrics => Self::Lyrics,
            id3::frame::SynchronisedLyricsType::Transcription => Self::Transcription,
            id3::frame::SynchronisedLyricsType::PartName => Self::PartName,
            id3::frame::SynchronisedLyricsType::Event => Self::Event,
            id3::frame::SynchronisedLyricsType::Chord => Self::Chord,
            id3::frame::SynchronisedLyricsType::Trivia => Self::Trivia,
        }
    }
}

impl TryFrom<u8> for SynchronizedLyricsType {
    type Error = String;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::from_repr(value).ok_or_else(|| "Invalid repr".to_owned())
    }
}

/// The format of a lyrics timestamp
#[derive(Deserialize, Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, FromRepr)]
#[repr(u8)]
#[serde(try_from = "u8")]
pub enum TimestampFormat {
    // Absolute time, using MPEG frames as unit.
    Mpeg = 1,
    // Absolute time, using milliseconds as unit.
    Ms = 2,
}

impl TryFrom<u8> for TimestampFormat {
    type Error = String;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::from_repr(value).ok_or_else(|| "Invalid repr".to_owned())
    }
}

impl From<id3::frame::TimestampFormat> for TimestampFormat {
    fn from(value: id3::frame::TimestampFormat) -> Self {
        match value {
            id3::frame::TimestampFormat::Mpeg => Self::Mpeg,
            id3::frame::TimestampFormat::Ms => Self::Ms,
        }
    }
}
