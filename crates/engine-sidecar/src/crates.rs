//! Persistent Crates stored with openDJ's crate API (`PlaylistKind::Crate`).

use std::collections::HashSet;

use autodj_protocol::{Crate, CrateTracksRequest, CreateCrateRequest, RenameCrateRequest};
use opendj_library::{Library, Playlist, PlaylistKind};

type CrateResult<T> = Result<T, (&'static str, String)>;

fn crate_tracks(library: &Library, playlist_id: i64) -> CrateResult<Vec<usize>> {
    library.playlist_tracks(playlist_id).map_err(|error| {
        (
            "library_failed",
            format!("failed to read crate tracks: {error}"),
        )
    })
}

fn resolve_crate(library: &Library, crate_id: usize) -> CrateResult<Playlist> {
    let db_id = i64::try_from(crate_id)
        .ok()
        .filter(|id| *id > 0)
        .ok_or_else(|| {
            (
                "crate_not_found",
                format!("crate {crate_id} is not in the Library"),
            )
        })?;
    let playlists = library
        .playlists()
        .map_err(|error| ("library_failed", format!("failed to read crates: {error}")))?;
    playlists
        .into_iter()
        .find(|playlist| {
            playlist.id == db_id
                && playlist.kind == PlaylistKind::Crate
                && playlist.parent.is_none()
        })
        .ok_or_else(|| {
            (
                "crate_not_found",
                format!("crate {crate_id} is not in the Library"),
            )
        })
}

fn valid_name(raw: &str) -> CrateResult<String> {
    let name = raw.trim();
    if name.is_empty() {
        Err(("invalid_request", "crate name must not be empty".into()))
    } else {
        Ok(name.to_string())
    }
}

fn existing_track_ids(library: &Library) -> CrateResult<HashSet<usize>> {
    let tracks = library
        .all_tracks(|_| true)
        .map_err(|error| ("library_failed", format!("failed to read Library: {error}")))?;
    Ok(tracks.into_iter().map(|track| track.id).collect())
}

fn existing_only(library: &Library, track_ids: &[usize]) -> CrateResult<Vec<usize>> {
    let existing = existing_track_ids(library)?;
    Ok(track_ids
        .iter()
        .copied()
        .filter(|track_id| existing.contains(track_id))
        .collect())
}

fn record(library: &Library, playlist: &Playlist) -> CrateResult<Crate> {
    Ok(Crate {
        crate_id: playlist.id as usize,
        name: playlist.name.clone(),
        track_ids: crate_tracks(library, playlist.id)?,
    })
}

/// Lists the top-level Crates with their track membership.
pub fn list(library: &Library) -> CrateResult<Vec<Crate>> {
    let playlists = library
        .playlists()
        .map_err(|error| ("library_failed", format!("failed to read crates: {error}")))?;
    let mut crates = Vec::new();
    for playlist in playlists {
        if playlist.kind == PlaylistKind::Crate && playlist.parent.is_none() {
            crates.push(record(library, &playlist)?);
        }
    }
    Ok(crates)
}

pub fn create(library: &mut Library, request: &CreateCrateRequest) -> CrateResult<Crate> {
    let name = valid_name(&request.name)?;
    let id = library
        .create_crate(&name, None)
        .map_err(|error| ("library_failed", format!("failed to create crate: {error}")))?;
    let track_ids = existing_only(library, &request.track_ids)?;
    if !track_ids.is_empty()
        && let Err(error) = library.add_to_playlist(id, &track_ids)
    {
        let _ = library.delete_playlist(id);
        return Err(("library_failed", format!("failed to fill crate: {error}")));
    }
    let playlist = resolve_crate(library, id as usize)?;
    record(library, &playlist)
}

pub fn rename(library: &mut Library, request: &RenameCrateRequest) -> CrateResult<Crate> {
    let playlist = resolve_crate(library, request.crate_id)?;
    let name = valid_name(&request.name)?;
    library
        .rename_playlist(playlist.id, &name)
        .map_err(|error| ("library_failed", format!("failed to rename crate: {error}")))?;
    let track_ids = crate_tracks(library, playlist.id)?;
    Ok(Crate {
        crate_id: playlist.id as usize,
        name,
        track_ids,
    })
}

pub fn delete(library: &mut Library, crate_id: usize) -> CrateResult<()> {
    let playlist = resolve_crate(library, crate_id)?;
    library
        .delete_playlist(playlist.id)
        .map_err(|error| ("library_failed", format!("failed to delete crate: {error}")))?;
    Ok(())
}

pub fn add_tracks(library: &mut Library, request: &CrateTracksRequest) -> CrateResult<Crate> {
    let playlist = resolve_crate(library, request.crate_id)?;
    let track_ids = existing_only(library, &request.track_ids)?;
    if !track_ids.is_empty() {
        library
            .add_to_playlist(playlist.id, &track_ids)
            .map_err(|error| {
                (
                    "library_failed",
                    format!("failed to add crate tracks: {error}"),
                )
            })?;
    }
    record(library, &playlist)
}

pub fn remove_tracks(library: &mut Library, request: &CrateTracksRequest) -> CrateResult<Crate> {
    let playlist = resolve_crate(library, request.crate_id)?;
    let remove: HashSet<usize> = request.track_ids.iter().copied().collect();
    let kept: Vec<usize> = crate_tracks(library, playlist.id)?
        .into_iter()
        .filter(|track_id| !remove.contains(track_id))
        .collect();
    library
        .set_playlist_tracks(playlist.id, &kept)
        .map_err(|error| {
            (
                "library_failed",
                format!("failed to remove crate tracks: {error}"),
            )
        })?;
    Ok(Crate {
        crate_id: playlist.id as usize,
        name: playlist.name,
        track_ids: kept,
    })
}
