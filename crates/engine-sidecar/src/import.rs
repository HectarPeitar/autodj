use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::Path;

use autodj_protocol::{ImportError, ImportResponse, ImportedTrack};
use opendj_engine::scan::{find_audio_files, is_audio, read_track};
use opendj_library::Library;
use opendj_library::playlist_files;

pub fn import_paths(library: &mut Library, paths: &[String]) -> Result<ImportResponse, String> {
    let mut response = ImportResponse::default();
    let mut seen_tracks = HashSet::new();
    for path in paths {
        import_path(library, Path::new(path), &mut response, &mut seen_tracks)?;
    }
    Ok(response)
}

fn import_path(
    library: &mut Library,
    path: &Path,
    response: &mut ImportResponse,
    seen_tracks: &mut HashSet<usize>,
) -> Result<(), String> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            push_error(response, path, "not_found", "path does not exist");
            return Ok(());
        }
        Err(error) => {
            push_error(
                response,
                path,
                "unreadable",
                format!("cannot read path: {error}"),
            );
            return Ok(());
        }
    };
    if metadata.is_dir() {
        for file in find_audio_files(path) {
            add_audio_file(library, &file, response, seen_tracks)?;
        }
    } else if metadata.is_file() {
        if playlist_files::is_playlist_file(path) {
            import_playlist(library, path, response, seen_tracks)?;
        } else if is_audio(path) {
            add_audio_file(library, path, response, seen_tracks)?;
        } else {
            push_error(
                response,
                path,
                "unsupported",
                "not a folder, playlist file, or supported audio file",
            );
        }
    } else {
        push_error(
            response,
            path,
            "unsupported",
            "not a regular file or folder",
        );
    }
    Ok(())
}

fn import_playlist(
    library: &mut Library,
    path: &Path,
    response: &mut ImportResponse,
    seen_tracks: &mut HashSet<usize>,
) -> Result<(), String> {
    let list = match playlist_files::read(path) {
        Ok(list) => list,
        Err(error) => {
            push_error(
                response,
                path,
                "invalid_playlist",
                format!("cannot read playlist: {error}"),
            );
            return Ok(());
        }
    };
    let dir = path.parent().unwrap_or_else(|| Path::new(""));
    for entry in &list.entries {
        let candidates = playlist_files::candidates(entry, dir);
        let Some(file) = candidates.iter().find(|candidate| candidate.is_file()) else {
            if candidates.is_empty() {
                push_error(
                    response,
                    Path::new(&entry.location),
                    "unsupported",
                    "playlist entry is not a local file",
                );
            } else {
                push_error(
                    response,
                    &candidates[0],
                    "not_found",
                    "file named by playlist does not exist",
                );
            }
            continue;
        };
        if is_audio(file) {
            add_audio_file(library, file, response, seen_tracks)?;
        } else {
            push_error(
                response,
                file,
                "unsupported",
                "playlist entry is not a supported audio file",
            );
        }
    }
    Ok(())
}

fn add_audio_file(
    library: &mut Library,
    path: &Path,
    response: &mut ImportResponse,
    seen_tracks: &mut HashSet<usize>,
) -> Result<(), String> {
    let track = read_track(0, path);
    let mut added = library
        .add_files(&[track])
        .map_err(|error| format!("failed to write Library: {error}"))?;
    let track_id = added.remove(0).id;
    if seen_tracks.insert(track_id) {
        response.tracks.push(ImportedTrack { track_id });
    }
    Ok(())
}

fn push_error(response: &mut ImportResponse, path: &Path, code: &str, message: impl Into<String>) {
    response.errors.push(ImportError {
        path: path.to_string_lossy().into_owned(),
        code: code.to_string(),
        message: message.into(),
    });
}
