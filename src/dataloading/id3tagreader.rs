use crate::dataloading::lyricsfile::{classify_uslt, resolve_lyrics_for_file};
use crate::dataloading::songinfo::{Lyrics, SongInfo};
use iced::widget::image::Handle;
use id3::Result;
use id3::frame::PictureType;
use id3::{Tag, TagLike};
use std::path::Path;

pub fn read_song_info_from_filepath(file: impl AsRef<Path>) -> Result<SongInfo> {
    let path = file.as_ref();
    let tag = Tag::read_from_path(path)?;

    let album_art = tag
        .pictures()
        // use front cover if available
        .find(|pic| pic.picture_type == PictureType::CoverFront)
        // otherwise try to use any picture
        .or_else(|| tag.pictures().next())
        .cloned();

    let sylt = tag.synchronised_lyrics().next().cloned().map(Lyrics::from);
    let uslt = tag
        .lyrics()
        .next()
        .map(|frame| classify_uslt(frame.lang.clone(), frame.description.clone(), &frame.text));

    // Resolve sidecars and tags by sync kind/order (amended REQ-001).
    let lyrics = resolve_lyrics_for_file(path, sylt, uslt);

    Ok(SongInfo::new(
        tag.track().unwrap_or_default(),
        tag.title().unwrap_or_default().to_owned(),
        tag.artist().unwrap_or_default().to_owned(),
        tag.genre().unwrap_or_default().to_owned(),
        album_art.map(|img| Handle::from_bytes(img.data)),
        lyrics,
    ))
}
