use crate::dataloading::songinfo::{Lyrics, SongInfo};
use iced::widget::image::Handle;
use id3::Result;
use id3::frame::PictureType;
use id3::{Tag, TagLike};
use std::path::Path;

pub fn read_song_info_from_filepath(file: impl AsRef<Path>) -> Result<SongInfo> {
    let tag = Tag::read_from_path(file)?;

    let album_art = tag
        .pictures()
        // use front cover if available
        .find(|pic| pic.picture_type == PictureType::CoverFront)
        // otherwise try to use any picture
        .or_else(|| tag.pictures().next())
        .cloned();

    // Prefer synchronized Lyrics if available, else unsynchronized or None
    let lyrics = tag.synchronised_lyrics().next().cloned().map_or_else(
        || tag.lyrics().next().cloned().map(Lyrics::Unsynchronized),
        |sl| Some(Lyrics::Synchronized(sl)),
    );

    Ok(SongInfo::new(
        tag.track().unwrap_or_default(),
        tag.title().unwrap_or_default().to_owned(),
        tag.artist().unwrap_or_default().to_owned(),
        tag.genre().unwrap_or_default().to_owned(),
        album_art.map(|img| Handle::from_bytes(img.data)),
        lyrics,
    ))
}
