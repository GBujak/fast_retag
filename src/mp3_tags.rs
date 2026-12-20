use crate::dto::{AlbumMetadata, ImageFile, Metadata, MusicDir};
use anyhow::{Ok, Result};
use chrono::Datelike;
use id3::frame::Picture;
use id3::{Tag, TagLike};
use image::{ImageFormat, ImageReader};
use std::io::Cursor;
use std::path::{Path, PathBuf};

pub fn get_mp3_metadata(path: impl AsRef<Path>, track: u32) -> Result<Metadata> {
    let tag = Tag::read_from_path(path).unwrap_or(Tag::new());

    fn fix_toml_string(it: String) -> String {
        it.replace(char::from(0), "").replace('"', "\\\"")
    }

    Ok(Metadata {
        artist: tag.artist().map(str::to_owned).map(fix_toml_string),
        title: tag
            .title()
            .map(str::to_owned)
            .map(fix_toml_string)
            .unwrap_or(String::new()),
        track: tag.track().unwrap_or(track),
        album: tag
            .album()
            .map(str::to_owned)
            .map(fix_toml_string)
            .unwrap_or(String::new()),
        album_artist: tag
            .artist()
            .map(str::to_owned)
            .map(fix_toml_string)
            .unwrap_or(String::new()),
        year: tag.year().unwrap_or(
            tag.date_released().map(|it| it.year).unwrap_or(
                tag.original_date_released().map(|it| it.year).unwrap_or(
                    tag.date_recorded()
                        .map(|it| it.year)
                        .unwrap_or(chrono::Utc::now().year()),
                ),
            ),
        ) as u32,
    })
}

/// Resolve a directory from a config against `base_path` (the scan root
/// recorded in the config, or the `--root` override). Relative paths are
/// joined onto the base; absolute paths are used as-is, and a `None` base
/// (legacy configs) leaves paths relative to the current directory.
pub fn resolve_dir_path(base_path: Option<&Path>, dir_path: &str) -> PathBuf {
    let path = Path::new(dir_path);
    match base_path {
        Some(base) if !path.is_absolute() => base.join(path),
        _ => path.to_path_buf(),
    }
}

pub fn save_music_dirs(dirs: Vec<MusicDir>, base_path: Option<&Path>) -> Result<()> {
    let total_size = dirs.iter().flat_map(|it| it.music_files.iter()).count();
    let mut current = 0;

    for dir in dirs {
        let AlbumMetadata {
            ref album,
            ref album_artist,
            year,
        } = dir.metadata;

        let dir_path = resolve_dir_path(base_path, &dir.path);
        let picture_path = dir.image_files.into_iter().find(|it| it.use_as_cover).map(
            |ImageFile { file_path, .. }| {
                let mut path = dir_path.clone();
                path.push(file_path);
                path
            },
        );

        let id3_picture = if let Some(path) = picture_path {
            Some(prepare_tag_picture(&path)?)
        } else {
            None
        };

        for (index, file) in dir.music_files.into_iter().enumerate() {
            let metadata = Metadata {
                track: (index as u32) + 1,
                title: file.metadata.title,
                artist: file.metadata.artist,
                album: album.clone(),
                album_artist: album_artist.clone(),
                year,
            };

            let mut path = dir_path.clone();
            path.push(file.file_path);

            current += 1;
            println!("Saving file [{current}/{total_size}] [{path:?}]");
            save_metadata_for_file(path.to_str().unwrap(), metadata, id3_picture.as_ref())?;
        }
    }

    Ok(())
}

fn save_metadata_for_file(path: &str, metadata: Metadata, picture: Option<&Picture>) -> Result<()> {
    let mut tag = Tag::read_from_path(path).unwrap_or(Tag::new());

    let artist = match metadata.artist.as_deref() {
        Some("") | None => metadata.album_artist.as_str(),
        Some(a) => a,
    };

    tag.set_artist(artist);
    tag.set_title(&metadata.title);
    tag.set_track(metadata.track);
    tag.set_album(&metadata.album);
    tag.set_album_artist(&metadata.album_artist);

    tag.set_year(metadata.year as i32);
    tag.set_date_released(id3::Timestamp {
        year: metadata.year as i32,
        ..Default::default()
    });
    tag.set_original_date_released(id3::Timestamp {
        year: metadata.year as i32,
        ..Default::default()
    });
    tag.set_date_recorded(id3::Timestamp {
        year: metadata.year as i32,
        ..Default::default()
    });

    if let Some(picture) = picture {
        tag.add_frame(picture.clone());
    }

    tag.write_to_path(path, tag.version())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_join_onto_base() {
        let base = Some(Path::new("/music"));
        assert_eq!(
            resolve_dir_path(base, "Album A"),
            PathBuf::from("/music/Album A")
        );
        assert_eq!(resolve_dir_path(base, "."), PathBuf::from("/music/."));
    }

    #[test]
    fn absolute_paths_ignore_base_and_missing_base_is_cwd_relative() {
        assert_eq!(
            resolve_dir_path(Some(Path::new("/music")), "/elsewhere/A"),
            PathBuf::from("/elsewhere/A")
        );
        assert_eq!(
            resolve_dir_path(None, "./Album A"),
            PathBuf::from("./Album A")
        );
    }
}

fn prepare_tag_picture(image_path: &Path) -> Result<Picture> {
    let img = ImageReader::open(image_path)?.decode()?;
    let img = img.resize_to_fill(512, 512, image::imageops::FilterType::Triangle);
    let mut buff = Vec::<u8>::with_capacity(4096);
    img.write_to(&mut Cursor::new(&mut buff), ImageFormat::Jpeg)?;

    Ok(Picture {
        mime_type: "image/jpg".into(),
        picture_type: id3::frame::PictureType::CoverFront,
        description: "Cover".into(),
        data: buff,
    })
}
