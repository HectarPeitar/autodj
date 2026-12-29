use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::Path;

use autodj_protocol::{ImportError, ImportResponse, ImportedTrack};
use opendj_engine::Track;
use opendj_engine::scan::{find_audio_files, is_audio, read_track};
use opendj_library::Library;
use opendj_library::playlist_files;

/// Track metadata read from requested paths, and the paths that could not be imported.
#[derive(Debug, Default)]
pub struct ResolvedImport {
    pub tracks: Vec<Track>,
    pub errors: Vec<ImportError>,
}

/// Reads folders, playlists and files into track metadata without touching the Library.
pub fn resolve_paths(paths: &[String]) -> ResolvedImport {
    let mut resolved = ResolvedImport::default();
    for path in paths {
        resolve_path(Path::new(path), &mut resolved);
    }
    resolved
}

/// Writes resolved tracks to the Library and turns the result into an import response.
pub fn apply_import(
    library: &mut Library,
    resolved: ResolvedImport,
) -> Result<ImportResponse, String> {
    let added = if resolved.tracks.is_empty() {
        Vec::new()
    } else {
        library
            .add_files(&resolved.tracks)
            .map_err(|error| format!("failed to write Library: {error}"))?
    };
    let mut seen_tracks = HashSet::new();
    let mut response = ImportResponse {
        tracks: Vec::new(),
        errors: resolved.errors,
    };
    for track in added {
        if seen_tracks.insert(track.id) {
            response.tracks.push(ImportedTrack { track_id: track.id });
        }
    }
    Ok(response)
}

fn resolve_path(path: &Path, resolved: &mut ResolvedImport) {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            push_error(resolved, path, "not_found", "path does not exist");
            return;
        }
        Err(error) => {
            push_error(
                resolved,
                path,
                "unreadable",
                format!("cannot read path: {error}"),
            );
            return;
        }
    };
    if metadata.is_dir() {
        for file in find_audio_files(path) {
            add_audio_file(resolved, &file);
        }
    } else if metadata.is_file() {
        if playlist_files::is_playlist_file(path) {
            resolve_playlist(path, resolved);
        } else if is_audio(path) {
            add_audio_file(resolved, path);
        } else {
            push_error(
                resolved,
                path,
                "unsupported",
                "not a folder, playlist file, or supported audio file",
            );
        }
    } else {
        push_error(
            resolved,
            path,
            "unsupported",
            "not a regular file or folder",
        );
    }
}

fn resolve_playlist(path: &Path, resolved: &mut ResolvedImport) {
    let list = match playlist_files::read(path) {
        Ok(list) => list,
        Err(error) => {
            push_error(
                resolved,
                path,
                "invalid_playlist",
                format!("cannot read playlist: {error}"),
            );
            return;
        }
    };
    let dir = path.parent().unwrap_or_else(|| Path::new(""));
    for entry in &list.entries {
        let candidates = playlist_files::candidates(entry, dir);
        let Some(file) = candidates.iter().find(|candidate| candidate.is_file()) else {
            if candidates.is_empty() {
                push_error(
                    resolved,
                    Path::new(&entry.location),
                    "unsupported",
                    "playlist entry is not a local file",
                );
            } else {
                push_error(
                    resolved,
                    &candidates[0],
                    "not_found",
                    "file named by playlist does not exist",
                );
            }
            continue;
        };
        if is_audio(file) {
            add_audio_file(resolved, file);
        } else {
            push_error(
                resolved,
                file,
                "unsupported",
                "playlist entry is not a supported audio file",
            );
        }
    }
}

fn add_audio_file(resolved: &mut ResolvedImport, path: &Path) {
    resolved.tracks.push(read_track(0, path));
}

fn push_error(resolved: &mut ResolvedImport, path: &Path, code: &str, message: impl Into<String>) {
    resolved.errors.push(ImportError {
        path: path.to_string_lossy().into_owned(),
        code: code.to_string(),
        message: message.into(),
    });
}
