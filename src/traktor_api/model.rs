use crate::dataloading::songinfo::Lyrics;
use bytes::Bytes;
use iced::futures::channel::mpsc;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataloading::songinfo::{SynchronizedLyricsType, TimestampFormat};

    /// A synchronized payload (the shape the cover-loader sends for an ID3
    /// `SYLT` frame) deserializes and converts into the matching `Lyrics`
    /// variant with all fields carried over.
    #[test]
    fn synchronized_lyrics_payload_converts() {
        let payload: Lyrics = serde_json::from_str(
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

        let Lyrics::Synchronized {
            language,
            description,
            timestamp_format,
            content_type,
            content,
        } = Lyrics::from(payload)
        else {
            panic!("expected synchronized lyrics");
        };

        assert_eq!(language, "eng");
        assert_eq!(description, "");
        assert_eq!(timestamp_format, TimestampFormat::Ms);
        assert_eq!(content_type, SynchronizedLyricsType::Lyrics);
        assert_eq!(
            content,
            vec![(0, "line one".to_owned()), (12300, "line two".to_owned())]
        );
    }

    /// An unsynchronized payload (the shape the cover-loader sends for an ID3
    /// `USLT` frame) deserializes and converts into the matching `Lyrics`
    /// variant.
    #[test]
    fn unsynchronized_lyrics_payload_converts() {
        let payload: Lyrics = serde_json::from_str(
            r#"{
                "type": "unsynchronized",
                "language": "eng",
                "description": "",
                "text": "line one\nline two"
            }"#,
        )
        .unwrap();

        let Lyrics::Unsynchronized {
            language,
            description: _,
            text,
        } = payload
        else {
            panic!("expected unsynchronized lyrics");
        };

        assert_eq!(language, "eng");
        assert_eq!(text, "line one\nline two");
    }

    /// A wordSynchronized payload deserializes into the matching `Lyrics`
    /// variant; optional `endMs` may be present, omitted or null.
    #[test]
    fn word_synchronized_lyrics_payload_converts() {
        use crate::dataloading::songinfo::{Word, WordSynchronizedLine};

        let payload: Lyrics = serde_json::from_str(
            r#"{
                "type": "wordSynchronized",
                "language": "en",
                "description": "lyricsfile",
                "lines": [
                    {
                        "text": "Hello world",
                        "startMs": 1200,
                        "endMs": 2800,
                        "words": [
                            { "text": "Hello ", "startMs": 1200, "endMs": 1900 },
                            { "text": "world", "startMs": 1900 },
                            { "text": "!", "startMs": 2800, "endMs": null }
                        ]
                    }
                ]
            }"#,
        )
        .unwrap();

        let Lyrics::WordSynchronized {
            language,
            description,
            lines,
        } = payload
        else {
            panic!("expected word-synchronized lyrics");
        };

        assert_eq!(language, "en");
        assert_eq!(description, "lyricsfile");
        assert_eq!(
            lines,
            vec![WordSynchronizedLine {
                text: "Hello world".to_owned(),
                start_ms: 1200,
                end_ms: Some(2800),
                words: vec![
                    Word {
                        text: "Hello ".to_owned(),
                        start_ms: 1200,
                        end_ms: Some(1900),
                    },
                    Word {
                        text: "world".to_owned(),
                        start_ms: 1900,
                        end_ms: None,
                    },
                    Word {
                        text: "!".to_owned(),
                        start_ms: 2800,
                        end_ms: None,
                    },
                ],
            }]
        );
    }

    /// Raw `SYLT` numbers map onto the `id3` crate enums; unknown values fall
    /// back to the closest default instead of failing.
    #[test]
    fn synchronized_lyrics_payload_maps_raw_enum_values() {
        let payload: Lyrics = serde_json::from_str(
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

        let Lyrics::Synchronized {
            language: _,
            description: _,
            timestamp_format,
            content_type,
            content: _,
        } = payload
        else {
            panic!("expected synchronized lyrics");
        };

        assert_eq!(timestamp_format, TimestampFormat::Mpeg);
        assert_eq!(content_type, SynchronizedLyricsType::Trivia);
    }
}
