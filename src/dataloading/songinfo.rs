use iced::widget::image;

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

#[derive(Debug, Clone, Ord, PartialOrd, Eq, PartialEq)]
pub enum Lyrics {
    Unsynchronized(id3::frame::Lyrics),
    Synchronized(id3::frame::SynchronisedLyrics),
}
