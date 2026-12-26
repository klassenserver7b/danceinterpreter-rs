use crate::dataloading::dataprovider::PlaylistItem;
use crate::dataloading::songinfo::{Lyrics, SongInfo};
use crate::traktor_api::{
    AppMessage, ChannelState, DeckContentState, DeckState, MixerState, ServerMessage, State,
    StateUpdate,
};
use iced::futures::channel::mpsc::UnboundedSender;
use iced::widget::image;
use std::collections::HashMap;
use std::fmt::Display;
use std::mem;
use std::net::SocketAddr;
use std::time::Instant;

pub const TRAKTOR_SERVER_DEFAULT_ADDR: &str = "127.0.0.1:8085";

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum TraktorNextMode {
    DeckByPosition,
    DeckByNumber,
    PlaylistByNumber,
    PlaylistByName,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum TraktorSyncMode {
    Relative,
    AbsoluteByNumber,
    AbsoluteByName,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum TraktorSyncAction {
    Relative(isize),
    PlaylistAbsolute(usize),
}

impl Display for TraktorNextMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl Display for TraktorSyncMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

#[derive(Debug, Clone)]
pub enum TraktorMessage {
    ServerMessage(Box<ServerMessage>),
    EnableSync(bool),
    SetSyncMode(TraktorSyncMode),
    SetNextMode(TraktorNextMode),
    SetNextModeFallback(TraktorNextMode),
    EnableServer(bool),
    ChangeAddress(String),
    SubmitAddress,
    ChangeAndSubmitAddress(String),
    EnableDebugLogging(bool),
    Reconnect,
}

#[derive(Debug, Clone, Copy)]
pub enum ConnectionState {
    Disconnected,
    CoverLoader,
    Traktor,
    Connected,
}

impl ConnectionState {
    /// Short status text for the LED in the Traktor card; the LED color
    /// carries the connected/disconnected nuance.
    pub const fn summary(self) -> &'static str {
        match self {
            Self::Connected => "Traktor & Cover Loader",
            Self::Traktor => "Traktor",
            Self::CoverLoader => "Cover Loader",
            Self::Disconnected => "No clients",
        }
    }
}

#[allow(clippy::struct_excessive_bools)]
pub struct TraktorDataProvider {
    pub address: String,
    pub submitted_address: String,
    enabled: bool,

    pub next_mode: TraktorNextMode,
    pub next_mode_fallback: TraktorNextMode,
    pub sync: bool,
    pub sync_mode: TraktorSyncMode,

    channel: Option<UnboundedSender<AppMessage>>,

    pub state: Option<State>,
    covers: HashMap<String, image::Handle>,
    lyrics: HashMap<String, Lyrics>,
    pub cover_loader_addr: Option<SocketAddr>,

    sync_x_fader_is_left: bool,

    cached_song_info: Option<SongInfo>,
    cached_next_song_info: Option<SongInfo>,
    cached_sync_action: TraktorSyncAction,
    should_scroll: bool,

    /// Local arrival time of each deck's latest play-state update, for
    /// interpolating the playback position at view time.
    play_state_at: [Option<Instant>; 4],
    /// Deck currently driving the song info, if any.
    current_deck: Option<usize>,

    pub debug_logging: bool,
}

impl Default for TraktorDataProvider {
    fn default() -> Self {
        Self {
            enabled: false,
            address: String::new(),
            submitted_address: String::new(),
            channel: None,

            next_mode: TraktorNextMode::DeckByNumber,
            next_mode_fallback: TraktorNextMode::DeckByPosition,
            sync: false,
            sync_mode: TraktorSyncMode::Relative,

            state: None,
            covers: HashMap::new(),
            lyrics: HashMap::new(),

            sync_x_fader_is_left: true,

            cached_song_info: None,
            cached_next_song_info: None,
            cached_sync_action: TraktorSyncAction::Relative(0),
            should_scroll: false,

            play_state_at: [None; 4],
            current_deck: None,

            cover_loader_addr: None,

            debug_logging: false,
        }
    }
}

impl TraktorDataProvider {
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        self.cover_loader_addr = None;
        self.state = None;
        self.play_state_at = [None; 4];
        self.current_deck = None;
    }
    pub fn is_ready(&self) -> bool {
        self.enabled && self.channel.as_ref().is_some_and(|c| !c.is_closed())
    }

    pub fn reconnect(&mut self) {
        self.state = None;
        self.sync_x_fader_is_left = true;
        self.play_state_at = [None; 4];
        self.update_song_info(&[]);

        self.send_message(AppMessage::Reconnect {
            debug_logging: self.debug_logging,
        });
    }

    pub fn get_socket_addr(&self) -> Option<SocketAddr> {
        if !self.enabled {
            return None;
        }

        if self.submitted_address.is_empty() {
            return TRAKTOR_SERVER_DEFAULT_ADDR.parse().ok();
        }

        self.submitted_address.parse().ok()
    }

    pub fn get_song_info(&self) -> Option<&SongInfo> {
        if !self.is_ready() {
            return None;
        }

        self.cached_song_info.as_ref()
    }

    /// Interpolated playback position of the deck driving the current song,
    /// in milliseconds: `position + elapsed × speed` since the deck's
    /// latest play-state update — frozen while paused, clamped to the track
    /// length. `None` while no deck drives the song info (disconnected,
    /// muted out, nothing loaded).
    pub fn get_playback_position_ms(&self) -> Option<f64> {
        if !self.is_ready() {
            return None;
        }

        let state = self.state.as_ref()?;
        let deck_index = self.current_deck?;
        let deck = state.decks.get(deck_index)?;
        let elapsed_secs = self
            .play_state_at
            .get(deck_index)
            .copied()
            .flatten()
            .map_or(0.0, |at| at.elapsed().as_secs_f64());

        Some(
            interpolate_position(
                deck.play_state.position,
                deck.play_state.speed,
                elapsed_secs,
                deck.content.track_length,
            ) * 1000.0,
        )
    }

    pub fn get_next_song_info(&self) -> Option<&SongInfo> {
        if !self.is_ready() {
            return None;
        }

        self.cached_next_song_info.as_ref()
    }

    pub const fn get_connection_state(&self) -> ConnectionState {
        if !self.enabled {
            ConnectionState::Disconnected
        } else if self.cover_loader_addr.is_some() && self.state.is_some() {
            ConnectionState::Connected
        } else if self.state.is_some() {
            ConnectionState::Traktor
        } else if self.cover_loader_addr.is_some() {
            ConnectionState::CoverLoader
        } else {
            ConnectionState::Disconnected
        }
    }

    fn get_deck_score(deck: &DeckState, channel: &ChannelState, mixer: &MixerState) -> f64 {
        if !deck.content.is_loaded || deck.play_state.speed == 0.0 || channel.volume == 0.0 {
            return 0.0;
        }

        if channel.x_fader_left && mixer.x_fader > 0.5 {
            (1.0 - mixer.x_fader) * 2.0
        } else if channel.x_fader_right && mixer.x_fader < 0.5 {
            mixer.x_fader * 2.0
        } else {
            1.0
        }
    }

    fn update_song_info(&mut self, playlist: &[PlaylistItem]) {
        let old_song_info = self.cached_song_info.take();
        self.cached_next_song_info = None;
        self.current_deck = None;

        if !self.is_ready() {
            return;
        }

        let Some(state) = self.state.as_ref() else {
            return;
        };

        let scores = (0..4)
            .map(|i| Self::get_deck_score(&state.decks[i], &state.channels[i], &state.mixer))
            .collect::<Vec<f64>>();

        let Some(max) = scores
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
        else {
            return;
        };
        let max_index = if *max.1 > 0.0 {
            max.0
        } else {
            return;
        };
        self.current_deck = Some(max_index);

        let content = &state.decks[max_index].content;
        let channel = &state.channels[max_index];

        let current_song_info = self.copy_song_info_from_deck(content, playlist);
        self.cached_song_info = Some(current_song_info.clone());

        if old_song_info != self.cached_song_info {
            self.should_scroll = true;
        }

        self.cached_next_song_info = self
            .try_get_next_with_mode(false, channel, playlist)
            .or_else(|| self.try_get_next_with_mode(true, channel, playlist));

        match self.sync_mode {
            TraktorSyncMode::AbsoluteByNumber => {
                let current_index = Self::find_by_number(playlist, content.number);

                self.cached_sync_action = current_index.map_or(
                    TraktorSyncAction::Relative(0),
                    TraktorSyncAction::PlaylistAbsolute,
                );
            }
            TraktorSyncMode::AbsoluteByName => {
                let current_index = Self::find_by_name(playlist, &current_song_info);

                self.cached_sync_action = current_index
                    .map_or(TraktorSyncAction::Relative(0), |ci| {
                        TraktorSyncAction::PlaylistAbsolute(ci)
                    });
            }
            TraktorSyncMode::Relative => {}
        }
    }

    fn try_get_next_with_mode(
        &self,
        fallback: bool,
        current_channel: &ChannelState,
        playlist: &[PlaylistItem],
    ) -> Option<SongInfo> {
        let mode = if fallback {
            self.next_mode_fallback
        } else {
            self.next_mode
        };

        if !self.is_ready() {
            return None;
        }

        let state = self.state.as_ref()?;

        let current_song_info = self.cached_song_info.as_ref()?;

        match mode {
            TraktorNextMode::DeckByPosition => {
                let is_on_left = if current_channel.x_fader_left {
                    true
                } else if current_channel.x_fader_right {
                    false
                } else {
                    return None;
                };

                let other_side = state.channels.iter().position(|c| {
                    if is_on_left {
                        c.x_fader_right
                    } else {
                        c.x_fader_left
                    }
                });

                let deck = other_side.map(|o| &state.decks[o]);
                deck.filter(|d| d.play_state.position < 0.5 * d.content.track_length)
                    .map(|d| self.copy_song_info_from_deck(&d.content, playlist))
            }
            TraktorNextMode::DeckByNumber => {
                let deck = state
                    .decks
                    .iter()
                    .find(|d| d.content.number == current_song_info.track_number + 1);

                deck.map(|d| self.copy_song_info_from_deck(&d.content, playlist))
            }
            TraktorNextMode::PlaylistByNumber => {
                let current_index = Self::find_by_number(playlist, current_song_info.track_number);

                current_index.and_then(|ci| playlist.get(ci + 1).map(|item| item.song.clone()))
            }
            TraktorNextMode::PlaylistByName => {
                let current_index = Self::find_by_name(playlist, current_song_info);

                current_index.and_then(|ci| playlist.get(ci + 1).map(|item| item.song.clone()))
            }
        }
    }

    fn copy_song_info_from_deck(
        &self,
        content: &DeckContentState,
        playlist: &[PlaylistItem],
    ) -> SongInfo {
        let mut song_info = SongInfo::new(
            content.number,
            content.title.clone(),
            content.artist.clone(),
            content.genre.clone(),
            self.covers.get(&content.file_path).cloned(),
            self.lyrics.get(&content.file_path).cloned(),
        );

        if song_info.album_art.is_none() {
            song_info.album_art = Self::find_by_name(playlist, &song_info)
                .and_then(|ci| playlist.get(ci))
                .and_then(|item| item.song.album_art.clone());
        }

        if song_info.lyrics.is_none() {
            song_info.lyrics = Self::find_by_name(playlist, &song_info)
                .and_then(|ci| playlist.get(ci))
                .and_then(|item| item.song.lyrics.clone());
        }

        song_info
    }

    /// Index of the first playlist row carrying `number`, if any.
    fn find_by_number(playlist: &[PlaylistItem], number: u32) -> Option<usize> {
        playlist
            .iter()
            .position(|item| number == item.song.track_number)
    }

    /// Index of the first playlist row matching `song` by artist + title.
    fn find_by_name(playlist: &[PlaylistItem], song: &SongInfo) -> Option<usize> {
        playlist
            .iter()
            .position(|item| Self::songs_name_match(song, &item.song))
    }

    pub fn songs_name_match(a: &SongInfo, b: &SongInfo) -> bool {
        // TODO: maybe change this to levenshtein or sth
        a.artist == b.artist && a.title == b.title
    }

    fn get_loaded_files(&self) -> Vec<String> {
        let Some(state) = self.state.as_ref() else {
            return Vec::new();
        };

        let mut files: Vec<String> = state
            .decks
            .iter()
            .map(|d| &d.content.file_path)
            .filter(|&f| !f.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        files.dedup();

        files
    }

    pub fn process_message(&mut self, message: ServerMessage, playlist: &[PlaylistItem]) {
        match message {
            ServerMessage::Ready(channel) => {
                self.channel = Some(channel);
                self.reconnect();
            }
            ServerMessage::Connect { initial_state, .. } => {
                self.sync_x_fader_is_left = initial_state.mixer.x_fader < 0.5;
                self.state = Some(*initial_state);
                self.play_state_at = [Some(Instant::now()); 4];
                self.update_song_info(playlist);
            }
            ServerMessage::Update(update) => {
                if let Some(state) = self.state.as_mut() {
                    if matches!(self.sync_mode, TraktorSyncMode::Relative)
                        && let StateUpdate::Mixer(new_mixer_state) = &update
                    {
                        let x_fader_old = state.mixer.x_fader;
                        let x_fader_new = new_mixer_state.x_fader;

                        let mut offset = 0;
                        if x_fader_old > 0.5 && x_fader_new <= 0.5 {
                            if self.sync_x_fader_is_left {
                                offset -= 1;
                            } else {
                                offset += 1;
                            }
                        } else if x_fader_old <= 0.5 && x_fader_new > 0.5 {
                            if self.sync_x_fader_is_left {
                                offset += 1;
                            } else {
                                offset -= 1;
                            }
                        }

                        if x_fader_new < 0.2 {
                            self.sync_x_fader_is_left = true;
                        } else if x_fader_new > 0.8 {
                            self.sync_x_fader_is_left = false;
                        }

                        self.cached_sync_action = match self.cached_sync_action {
                            TraktorSyncAction::Relative(prev) => {
                                TraktorSyncAction::Relative(prev + offset)
                            }
                            TraktorSyncAction::PlaylistAbsolute(_) => {
                                TraktorSyncAction::Relative(offset)
                            }
                        };
                    }

                    if let StateUpdate::DeckPlayState(id, _) = &update {
                        self.play_state_at[*id as usize] = Some(Instant::now());
                    }

                    state.apply_update(update);
                }
                self.update_song_info(playlist);
            }
            ServerMessage::CoverImage { path, data } => {
                self.covers.insert(path, image::Handle::from_bytes(data));

                let loaded_files = self.get_loaded_files();
                self.covers.retain(|path, _| loaded_files.contains(path));
            }
            ServerMessage::Lyrics { path, lyrics } => {
                self.lyrics.insert(path, lyrics);

                let loaded_files = self.get_loaded_files();
                self.lyrics.retain(|path, _| loaded_files.contains(path));
            }
            ServerMessage::Log(_) => {}
            ServerMessage::ClientChanged(addr) => {
                self.cover_loader_addr = addr;
            }
        }
    }

    pub const fn take_sync_action(&mut self) -> TraktorSyncAction {
        mem::replace(&mut self.cached_sync_action, TraktorSyncAction::Relative(0))
    }

    pub const fn take_should_scroll(&mut self) -> bool {
        let should_scroll = self.should_scroll;
        self.should_scroll = false;
        should_scroll
    }

    pub fn get_current_index(&self, playlist: &[PlaylistItem]) -> Option<usize> {
        self.get_song_info()
            .and_then(|traktor_song| Self::find_by_name(playlist, traktor_song))
    }

    fn send_message(&mut self, message: AppMessage) {
        if let Some(channel) = self.channel.as_ref()
            && channel.unbounded_send(message).is_err()
        {
            self.channel = None;
        }
    }

    pub const fn enabled(&self) -> bool {
        self.enabled
    }
}

/// Playback position interpolation: frozen while paused or scratching
/// backwards (`speed <= 0`), never negative, never past the track length.
const fn interpolate_position(
    position: f64,
    speed: f64,
    elapsed_secs: f64,
    track_length: f64,
) -> f64 {
    elapsed_secs
        .mul_add(speed.max(0.0), position)
        .clamp(0.0, track_length.max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traktor_api::DeckPlayState;
    use iced::futures::channel::mpsc;
    use std::array;

    /// After receiving a [ClientChanged](ServerMessage::ClientChanged) message with a [SockedAddr](SocketAddr), the provider should be in the [CoverLoader](ConnectionState::CoverLoader) state.
    /// After receiving a [ClientChanged](ServerMessage::ClientChanged) message without a [SockedAddr](SocketAddr), the provider should return to the [Disconnected](ConnectionState::Disconnected) state.
    #[test]
    fn connecting_cover_loader_sets_connection_state() {
        // Keep the receivers alive so the channel counts as "open" (ready).
        let (tx, _rx) = mpsc::unbounded();
        let mut provider = TraktorDataProvider {
            enabled: true,
            channel: Some(tx),
            ..Default::default()
        };

        assert!(matches!(
            provider.get_connection_state(),
            ConnectionState::Disconnected
        ));

        provider.process_message(
            ServerMessage::ClientChanged(Some(TRAKTOR_SERVER_DEFAULT_ADDR.parse().unwrap())),
            &[],
        );
        assert!(matches!(
            provider.get_connection_state(),
            ConnectionState::CoverLoader
        ));

        provider.process_message(ServerMessage::ClientChanged(None), &[]);
        assert!(matches!(
            provider.get_connection_state(),
            ConnectionState::Disconnected
        ));
    }

    /// Playback position interpolation: playing decks advance with elapsed
    /// time, paused or backwards-scratching decks freeze, and the result is
    /// clamped to `[0, track_length]`.
    #[test]
    fn position_interpolation_advances_freezes_and_clamps() {
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "{a} vs {b}");

        // Playing: advances with elapsed time.
        close(interpolate_position(10.0, 1.0, 5.0, 100.0), 15.0);
        close(interpolate_position(10.0, 1.41, 10.0, 100.0), 24.1);

        // Paused: frozen at the last reported position.
        close(interpolate_position(10.0, 0.0, 60.0, 100.0), 10.0);

        // Scratching backwards never rewinds past the last update.
        close(interpolate_position(10.0, -2.0, 5.0, 100.0), 10.0);

        // Clamped to the track length and to zero.
        close(interpolate_position(99.0, 1.0, 10.0, 100.0), 100.0);
        close(interpolate_position(1.0, 1.0, 10.0, 0.0), 0.0);
    }

    /// After receiving a [Connect](ServerMessage::Connect) message, the provider should be in the [Traktor](ConnectionState::Traktor) state.
    #[test]
    fn connecting_traktor_sets_connection_state() {
        // Keep the receivers alive so the channel counts as "open" (ready).
        let (tx, _rx) = mpsc::unbounded();
        let mut provider = TraktorDataProvider {
            enabled: true,
            channel: Some(tx),
            ..Default::default()
        };

        assert!(matches!(
            provider.get_connection_state(),
            ConnectionState::Disconnected
        ));

        let connect_message = ServerMessage::Connect {
            time_offset_ms: 0,
            initial_state: Box::new(get_sample_state()),
        };

        provider.process_message(connect_message, &[]);
        assert!(matches!(
            provider.get_connection_state(),
            ConnectionState::Traktor
        ));
    }

    /// After receiving a [ClientChanged](ServerMessage::ClientChanged) message with a [SockedAddr](SocketAddr), the provider should be in the [CoverLoader](ConnectionState::CoverLoader) state.
    /// After receiving a [Connect](ServerMessage::Connect) message, the provider should be in the [Connected](ConnectionState::Connected) state.
    /// After receiving a [ClientChanged](ServerMessage::ClientChanged) message without a [SockedAddr](SocketAddr), the provider should return to the [Traktor](ConnectionState::Traktor) state.
    #[test]
    fn connecting_cover_loader_and_traktor_sets_connection_state() {
        // Keep the receivers alive so the channel counts as "open" (ready).
        let (tx, _rx) = mpsc::unbounded();
        let mut provider = TraktorDataProvider {
            enabled: true,
            channel: Some(tx),
            ..Default::default()
        };

        assert!(matches!(
            provider.get_connection_state(),
            ConnectionState::Disconnected
        ));

        provider.process_message(
            ServerMessage::ClientChanged(Some(TRAKTOR_SERVER_DEFAULT_ADDR.parse().unwrap())),
            &[],
        );
        assert!(matches!(
            provider.get_connection_state(),
            ConnectionState::CoverLoader
        ));

        let connect_message = ServerMessage::Connect {
            time_offset_ms: 0,
            initial_state: Box::new(get_sample_state()),
        };

        provider.process_message(connect_message, &[]);
        assert!(matches!(
            provider.get_connection_state(),
            ConnectionState::Connected
        ));

        provider.process_message(ServerMessage::ClientChanged(None), &[]);
        assert!(matches!(
            provider.get_connection_state(),
            ConnectionState::Traktor
        ));

        provider.set_enabled(false);

        assert!(matches!(
            provider.get_connection_state(),
            ConnectionState::Disconnected
        ));
    }

    fn get_sample_state() -> State {
        let deck_state = DeckState {
            content: DeckContentState {
                is_loaded: false,
                number: 0,
                title: "".to_string(),
                artist: "".to_string(),
                album: "".to_string(),
                genre: "".to_string(),
                comment: "".to_string(),
                comment2: "".to_string(),
                label: "".to_string(),
                key: "".to_string(),
                file_path: "".to_string(),
                track_length: 0.0,
                bpm: 0.0,
            },
            play_state: DeckPlayState {
                timestamp: 0,
                position: 0.0,
                speed: 0.0,
            },
        };
        State {
            mixer: MixerState {
                x_fader: 0.0,
                master_volume: 0.0,
                cue_volume: 0.0,
                cue_mix: 0.0,
                mic_volume: 0.0,
            },
            channels: [ChannelState {
                cue: false,
                volume: 0.0,
                x_fader_left: false,
                x_fader_right: false,
            }; 4],
            decks: array::from_fn(|_| deck_state.clone()),
        }
    }

    /// A state with deck A loaded from `file_path`, playing (speed 1.0) and
    /// audible (channel volume 1.0), so it wins the deck score.
    fn playing_deck_state(file_path: &str) -> State {
        let mut state = get_sample_state();

        state.mixer = MixerState {
            x_fader: 0.0,
            master_volume: 0.0,
            cue_volume: 0.0,
            cue_mix: 0.0,
            mic_volume: 0.0,
        };
        state.channels[0] = ChannelState {
            cue: false,
            volume: 1.0,
            x_fader_left: true,
            x_fader_right: false,
        };
        state.decks[0] = DeckState {
            content: DeckContentState {
                is_loaded: true,
                number: 1,
                title: "Test Track".to_string(),
                artist: "Test Artist".to_string(),
                album: String::new(),
                genre: "Waltz".to_string(),
                comment: String::new(),
                comment2: String::new(),
                label: String::new(),
                key: String::new(),
                file_path: file_path.to_string(),
                track_length: 180.0,
                bpm: 90.0,
            },
            play_state: DeckPlayState {
                timestamp: 0,
                position: 0.0,
                speed: 1.0,
            },
        };

        state
    }

    fn unsynchronized_lyrics() -> Lyrics {
        Lyrics::Unsynchronized {
            language: "eng".to_string(),
            description: String::new(),
            text: "line one\nline two".to_string(),
        }
    }

    fn word_synchronized_lyrics() -> Lyrics {
        use crate::dataloading::songinfo::{Word, WordSynchronizedLine};

        Lyrics::WordSynchronized {
            language: "en".to_string(),
            description: "lyricsfile".to_string(),
            lines: vec![WordSynchronizedLine {
                text: "Hello world".to_string(),
                start_ms: 1200,
                end_ms: Some(2800),
                words: vec![
                    Word {
                        text: "Hello ".to_string(),
                        start_ms: 1200,
                        end_ms: Some(1900),
                    },
                    Word {
                        text: "world".to_string(),
                        start_ms: 1900,
                        end_ms: Some(2800),
                    },
                ],
            }],
        }
    }

    /// Lyrics uploaded for the loaded deck's file path end up in the current
    /// song info once the next state update recomputes it.
    #[test]
    fn lyrics_for_loaded_deck_reach_song_info() {
        let (tx, _rx) = mpsc::unbounded();
        let mut provider = TraktorDataProvider {
            enabled: true,
            channel: Some(tx),
            ..Default::default()
        };

        provider.process_message(
            ServerMessage::Connect {
                time_offset_ms: 0,
                initial_state: Box::new(playing_deck_state("/music/track.mp3")),
            },
            &[],
        );
        assert!(
            provider
                .get_song_info()
                .is_some_and(|song| song.lyrics.is_none())
        );

        provider.process_message(
            ServerMessage::Lyrics {
                path: "/music/track.mp3".to_owned(),
                lyrics: unsynchronized_lyrics(),
            },
            &[],
        );

        // Lyrics arrive asynchronously; a state update picks them up.
        provider.process_message(
            ServerMessage::Update(StateUpdate::Mixer(MixerState {
                x_fader: 0.0,
                master_volume: 0.0,
                cue_volume: 0.0,
                cue_mix: 0.0,
                mic_volume: 0.0,
            })),
            &[],
        );

        assert_eq!(
            provider.get_song_info().map(|song| &song.lyrics),
            Some(&Some(unsynchronized_lyrics()))
        );
    }

    /// Pushed word-synced lyrics reach the current song info and take
    /// precedence over a matching playlist row's fallback lyrics.
    #[test]
    fn word_synchronized_lyrics_for_loaded_deck_reach_song_info() {
        let (tx, _rx) = mpsc::unbounded();
        let mut provider = TraktorDataProvider {
            enabled: true,
            channel: Some(tx),
            ..Default::default()
        };

        let playlist = vec![PlaylistItem {
            song: SongInfo {
                title: "Test Track".to_string(),
                artist: "Test Artist".to_string(),
                lyrics: Some(unsynchronized_lyrics()),
                ..SongInfo::default()
            },
            played: false,
        }];

        provider.process_message(
            ServerMessage::Connect {
                time_offset_ms: 0,
                initial_state: Box::new(playing_deck_state("/music/track.mp3")),
            },
            &playlist,
        );

        provider.process_message(
            ServerMessage::Lyrics {
                path: "/music/track.mp3".to_owned(),
                lyrics: word_synchronized_lyrics(),
            },
            &playlist,
        );

        // Lyrics arrive asynchronously; a state update picks them up.
        provider.process_message(
            ServerMessage::Update(StateUpdate::Mixer(MixerState {
                x_fader: 0.0,
                master_volume: 0.0,
                cue_volume: 0.0,
                cue_mix: 0.0,
                mic_volume: 0.0,
            })),
            &playlist,
        );

        assert_eq!(
            provider.get_song_info().map(|song| &song.lyrics),
            Some(&Some(word_synchronized_lyrics()))
        );
    }

    /// Without an uploaded lyrics payload, the song info falls back to the
    /// lyrics of a playlist row matching the deck by artist + title.
    #[test]
    fn lyrics_fall_back_to_matching_playlist_row() {
        let (tx, _rx) = mpsc::unbounded();
        let mut provider = TraktorDataProvider {
            enabled: true,
            channel: Some(tx),
            ..Default::default()
        };

        let playlist = vec![PlaylistItem {
            song: SongInfo {
                title: "Test Track".to_string(),
                artist: "Test Artist".to_string(),
                lyrics: Some(unsynchronized_lyrics()),
                ..SongInfo::default()
            },
            played: false,
        }];

        provider.process_message(
            ServerMessage::Connect {
                time_offset_ms: 0,
                initial_state: Box::new(playing_deck_state("/music/track.mp3")),
            },
            &playlist,
        );

        assert_eq!(
            provider.get_song_info().map(|song| &song.lyrics),
            Some(&Some(unsynchronized_lyrics()))
        );
    }
}
