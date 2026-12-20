use crate::dto::{AlbumMetadata, ImageFile, MusicDir, MusicFile};
use crate::mp3_tags::get_mp3_metadata;
use anyhow::{anyhow, Context, Result};
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Scan `path` recursively, returning `(base_path, dirs)`.
///
/// `base_path` is the canonical (absolute) form of `path`; every
/// `MusicDir.path` is relative to it (`"."` for the root itself), so a
/// generated config can be applied from any working directory.
pub fn scan_dirs(path: PathBuf, verbose: bool) -> Result<(PathBuf, Vec<MusicDir>)> {
    let base = std::fs::canonicalize(&path)
        .with_context(|| format!("Failed to resolve scan directory {}", path.display()))?;
    let base = Arc::new(base);

    let (result_sender, result_receiver) = crossbeam_channel::unbounded::<Result<MusicDir>>();
    let (subdir_sender, subdir_receiver) = crossbeam_channel::unbounded::<PathBuf>();

    let cpus = std::thread::available_parallelism()
        .ok()
        .map(NonZero::get)
        .unwrap_or(1_usize);
    let idle = Arc::new(AtomicUsize::new(0));

    let mut thread_handles = vec![];
    for idx in 0..cpus {
        let result_sender = result_sender.clone();
        let subdir_sender = subdir_sender.clone();
        let subdir_receiver = subdir_receiver.clone();
        let idle = Arc::clone(&idle);

        let base = Arc::clone(&base);
        thread_handles.push(std::thread::spawn(move || {
            if verbose {
                eprintln!("Started thread [{idx}]");
            }

            loop {
                let idle_threads = idle.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                let subdir =
                    match subdir_receiver.recv_deadline(Instant::now() + Duration::from_millis(500)) {
                        Ok(subdir) => {
                            idle.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                            subdir
                        },
                        Err(_) => {
                            if idle_threads == cpus {
                                if verbose {
                                    eprintln!("Thread {idx} timed out getting new dir, it will quit");
                                }
                                break;
                            } else {
                                if verbose {
                                    eprintln!(
                                        "Thread {idx} timed out getting new dir but there are {} active threads so it will not quit",
                                        cpus - idle_threads
                                    );
                                }
                                idle.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                                continue;
                            }
                        }
                    };

                if verbose {
                    eprintln!("Thread {idx}: Scanning directory [{subdir:?}]");
                }
                let result: Result<(Option<MusicDir>, Vec<PathBuf>)> =
                    scan_dir(&subdir, &base);

                match result {
                    Ok((option_music_dir, subdirs)) => {
                        if let Some(music_dir) = option_music_dir {
                            result_sender.send(Ok(music_dir)).expect("Failed to send to the result sender");
                        }
                        for subdir in subdirs {
                            subdir_sender.send(subdir).expect("Failed to send to the subdir sender");
                        }
                    }
                    Err(err) => {
                        let _ = result_sender.send(Err(anyhow!(
                            "Error on thread {idx} scanning directory {subdir:?}: {err:?}"
                        )));
                    }
                }
            }

            if verbose {
                eprintln!("Thread {idx} exit");
            }
        }));
    }

    subdir_sender.send((*base).clone())?;
    drop(result_sender);
    drop(subdir_sender);

    for handle in thread_handles {
        let thread_id = handle.thread().id();
        if handle.join().is_err() {
            return Err(anyhow!("failed to join thread handle {:?}", thread_id));
        }
    }

    let mut results = vec![];
    for result in result_receiver {
        results.push(result?);
    }

    Ok(((*base).clone(), results))
}

fn scan_dir(path: &PathBuf, base: &Path) -> Result<(Option<MusicDir>, Vec<PathBuf>)> {
    let mut music_files: Vec<(u32, MusicFile)> = Vec::new();
    let mut subdirs: Vec<PathBuf> = Vec::new();
    let mut image_files: Vec<ImageFile> = Vec::new();
    let mut album_metadata: Option<AlbumMetadata> = None;

    for (index, file) in path.read_dir()?.enumerate() {
        let file = file?;

        if file.file_name().to_string_lossy().ends_with(".mp3") {
            let (track, track_metadata, new_album_metadata) =
                get_mp3_metadata(file.path(), index as u32)?.into_track_and_metadatas();
            album_metadata.get_or_insert(new_album_metadata);

            music_files.push((
                track,
                MusicFile {
                    file_path: assert_unicode_path(file.path().file_name().unwrap()),
                    metadata: track_metadata,
                },
            ));
        }

        if let Some("jpeg" | "jpg" | "png") = file.file_name().to_string_lossy().split('.').last() {
            image_files.push(ImageFile {
                file_path: assert_unicode_path(file.path().file_name().unwrap()),
                use_as_cover: false,
            });
        }

        if file.metadata()?.is_dir() {
            subdirs.push(file.path());
        }
    }

    let music_files = sorted_by_track_number(music_files);

    // Store the dir relative to the scan root; the root itself becomes ".",
    // so `base_path.join(path)` reproduces the scanned directory on apply.
    let relative = path.strip_prefix(base).unwrap_or(path.as_path());
    let relative = if relative.as_os_str().is_empty() {
        ".".to_string()
    } else {
        assert_unicode_path(relative)
    };

    Ok((
        album_metadata.map(|metadata| MusicDir {
            path: relative,
            metadata,
            music_files,
            image_files,
        }),
        subdirs,
    ))
}

fn sorted_by_track_number(mut music_files_with_tracks: Vec<(u32, MusicFile)>) -> Vec<MusicFile> {
    music_files_with_tracks.sort_by_key(|it| it.0);
    music_files_with_tracks.into_iter().map(|it| it.1).collect()
}

fn assert_unicode_path(path: impl AsRef<Path>) -> String {
    path.as_ref()
        .to_str()
        .unwrap_or_else(|| panic!("Path must be UTF-8! [{}]", path.as_ref().to_string_lossy()))
        .to_string()
}
