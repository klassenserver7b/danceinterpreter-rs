use crate::dataloading::songinfo::Lyrics;
use bytes::Bytes;
use iced::futures::channel::mpsc;
use id3::frame::{SynchronisedLyrics, SynchronisedLyricsType, TimestampFormat};
use serde::{Deserialize, Deserializer, Serialize};
use std::net::SocketAddr;

#[derive(Debug, Clone)]
pub enum AppMessage {
    Reconnect { debug_logging: bool },
}

#[derive(Debug, Clone)]
pub enum ServerMessage {
    Ready(mpsc::UnboundedSender<AppMessage>),
    Connect {
        time_offset_ms: u64,
        initial_state: Box<State>,
    },
    Update(StateUpdate),
    CoverImage {
        path: String,
        data: Bytes,
    },
    Lyrics {
        path: String,
        lyrics: Lyrics,
    },
    ClientChanged(Option<SocketAddr>),
    Log(String),
}

#[derive(Debug, Copy, Clone)]
pub enum ID {
    A = 0,
    B,
    C,
    D,
}

#[derive(Debug, Clone)]
pub enum StateUpdate {
    Mixer(MixerState),
    Channel(ID, ChannelState),
    DeckContent(ID, Box<DeckContentState>),
    DeckPlayState(ID, DeckPlayState),
}

#[derive(Debug, Clone)]
pub struct State {
    pub mixer: MixerState,
    pub channels: [ChannelState; 4],
    pub decks: [DeckState; 4],
}

impl State {
    pub fn apply_update(&mut self, update: StateUpdate) {
        match update {
            StateUpdate::Mixer(mixer) => self.mixer = mixer,
            StateUpdate::Channel(id, channel) => self.channels[id as usize] = channel,
            StateUpdate::DeckContent(id, deck_content) => {
                self.decks[id as usize].content = *deck_content;
            }
            StateUpdate::DeckPlayState(id, deck_play_state) => {
                self.decks[id as usize].play_state = deck_play_state;
            }
        }
    }
}

impl<'de> Deserialize<'de> for State {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct FlattenedState {
            mixer: MixerState,
            channel0: ChannelState,
            channel1: ChannelState,
            channel2: ChannelState,
            channel3: ChannelState,
            deck0content: DeckContentState,
            deck1content: DeckContentState,
            deck2content: DeckContentState,
            deck3content: DeckContentState,
            deck0playstate: DeckPlayState,
            deck1playstate: DeckPlayState,
            deck2playstate: DeckPlayState,
            deck3playstate: DeckPlayState,
        }

        let flattened_state: FlattenedState = Deserialize::deserialize(deserializer)?;

        Ok(Self {
            mixer: flattened_state.mixer,
            channels: [
                flattened_state.channel0,
                flattened_state.channel1,
                flattened_state.channel2,
                flattened_state.channel3,
            ],
            decks: [
                DeckState {
                    content: flattened_state.deck0content,
                    play_state: flattened_state.deck0playstate,
                },
                DeckState {
                    content: flattened_state.deck1content,
                    play_state: flattened_state.deck1playstate,
                },
                DeckState {
                    content: flattened_state.deck2content,
                    play_state: flattened_state.deck2playstate,
                },
                DeckState {
                    content: flattened_state.deck3content,
                    play_state: flattened_state.deck3playstate,
                },
            ],
        })
    }
}

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct MixerState {
    pub x_fader: f64,
    pub master_volume: f64,
    pub cue_volume: f64,
    pub cue_mix: f64,
    pub mic_volume: f64,
}

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct ChannelState {
    pub cue: bool,
    pub volume: f64,
    pub x_fader_left: bool,
    pub x_fader_right: bool,
}

#[derive(Debug, Clone)]
pub struct DeckState {
    pub content: DeckContentState,
    pub play_state: DeckPlayState,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DeckContentState {
    pub is_loaded: bool,

    pub number: u32,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub comment: String,
    pub comment2: String,
    pub label: String,

    pub key: String,
    pub file_path: String,
    pub track_length: f64,
    pub bpm: f64,
}

#[derive(Debug, Deserialize, Clone, Copy)]
pub struct DeckPlayState {
    pub timestamp: u64,
    pub position: f64,
    pub speed: f64,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(in crate::traktor_api) struct ConnectionResponse {
    pub session_id: String,
    pub debug_logging: bool,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(in crate::traktor_api) struct InitializeRequest {
    pub session_id: String,
    pub timestamp: u64,
    pub state: State,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(in crate::traktor_api) struct UpdateRequest<T> {
    pub session_id: String,
    pub state: T,
}

/// Lyrics uploaded by the cover-loader, mirroring the entries `music-metadata`
/// reports in `common.lyrics` for ID3 `SYLT` and `USLT` frames.
#[derive(Debug, Deserialize, Clone)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(in crate::traktor_api) enum LyricsPayload {
    /// Synchronized lyrics (ID3 `SYLT`), one `(timestamp, text)` pair per line.
    Synchronized {
        language: String,
        description: String,
        /// `1` = MPEG frames, `2` = milliseconds (see the `ID3v2` `SYLT` spec).
        timestamp_format: u8,
        /// `0` = other, `1` = lyrics, `2` = text transcription, …
        content_type: u8,
        content: Vec<(u32, String)>,
    },
    /// Unsynchronized lyrics (ID3 `USLT`), plain text.
    Unsynchronized {
        language: String,
        description: String,
        text: String,
    },
}

impl From<LyricsPayload> for Lyrics {
    fn from(payload: LyricsPayload) -> Self {
        match payload {
            LyricsPayload::Synchronized {
                language,
                description,
                timestamp_format,
                content_type,
                content,
            } => Self::Synchronized(SynchronisedLyrics {
                lang: language,
                description,
                timestamp_format: match timestamp_format {
                    1 => TimestampFormat::Mpeg,
                    _ => TimestampFormat::Ms,
                },
                content_type: match content_type {
                    1 => SynchronisedLyricsType::Lyrics,
                    2 => SynchronisedLyricsType::Transcription,
                    3 => SynchronisedLyricsType::PartName,
                    4 => SynchronisedLyricsType::Event,
                    5 => SynchronisedLyricsType::Chord,
                    6 => SynchronisedLyricsType::Trivia,
                    _ => SynchronisedLyricsType::Other,
                },
                content,
            }),
            LyricsPayload::Unsynchronized {
                language,
                description,
                text,
            } => Self::Unsynchronized(id3::frame::Lyrics {
                lang: language,
                description,
                text,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synchronized payload (the shape the cover-loader sends for an ID3
    /// `SYLT` frame) deserializes and converts into the matching `Lyrics`
    /// variant with all fields carried over.
    #[test]
    fn synchronized_lyrics_payload_converts() {
        let payload: LyricsPayload = serde_json::from_str(
            r#"{
                "type": "synchronized",
                "language": "eng",
                "description": "",
                "timestampFormat": 2,
                "contentType": 1,
                "content": [[0, "line one"], [12300, "line two"]]
            }"#,
        )
        .unwrap();

        let Lyrics::Synchronized(sylt) = Lyrics::from(payload) else {
            panic!("expected synchronized lyrics");
        };

        assert_eq!(sylt.lang, "eng");
        assert_eq!(sylt.description, "");
        assert_eq!(sylt.timestamp_format, TimestampFormat::Ms);
        assert_eq!(sylt.content_type, SynchronisedLyricsType::Lyrics);
        assert_eq!(
            sylt.content,
            vec![(0, "line one".to_owned()), (12300, "line two".to_owned())]
        );
    }

    /// An unsynchronized payload (the shape the cover-loader sends for an ID3
    /// `USLT` frame) deserializes and converts into the matching `Lyrics`
    /// variant.
    #[test]
    fn unsynchronized_lyrics_payload_converts() {
        let payload: LyricsPayload = serde_json::from_str(
            r#"{
                "type": "unsynchronized",
                "language": "eng",
                "description": "",
                "text": "line one\nline two"
            }"#,
        )
        .unwrap();

        let Lyrics::Unsynchronized(uslt) = Lyrics::from(payload) else {
            panic!("expected unsynchronized lyrics");
        };

        assert_eq!(uslt.lang, "eng");
        assert_eq!(uslt.text, "line one\nline two");
    }

    /// Raw `SYLT` numbers map onto the `id3` crate enums; unknown values fall
    /// back to the closest default instead of failing.
    #[test]
    fn synchronized_lyrics_payload_maps_raw_enum_values() {
        let payload: LyricsPayload = serde_json::from_str(
            r#"{
                "type": "synchronized",
                "language": "ger",
                "description": "",
                "timestampFormat": 1,
                "contentType": 6,
                "content": [[7, "syllable"]]
            }"#,
        )
        .unwrap();

        let Lyrics::Synchronized(sylt) = Lyrics::from(payload) else {
            panic!("expected synchronized lyrics");
        };

        assert_eq!(sylt.timestamp_format, TimestampFormat::Mpeg);
        assert_eq!(sylt.content_type, SynchronisedLyricsType::Trivia);
    }
}
