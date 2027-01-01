//! Library track metadata and status helpers.

use autodj_protocol::{AnalysisStatus, LibraryTrack, TrackFeatures};
use opendj_engine::Track;
use opendj_engine::cover::{self, Cover};
use opendj_engine::track::Source;

/// Trims a metadata tag and maps blank tags to unknown (`None`).
pub fn metadata_identity(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Display title: tag title, else the file stem, else a stable track label.
pub fn display_title(track: &Track) -> String {
    if let Some(title) = metadata_identity(&track.title) {
        return title;
    }
    if let Source::File(path) = &track.source
        && let Some(stem) = path.file_stem()
    {
        let stem = stem.to_string_lossy();
        if let Some(title) = metadata_identity(&stem) {
            return title;
        }
    }
    format!("Track {}", track.id)
}

/// Extracts cover art from one track's source file, if it is a file-backed track.
pub fn cover_for(track: &Track) -> Option<Cover> {
    match &track.source {
        Source::File(path) => cover::find(path, &track.album),
        _ => None,
    }
}

/// Loads the stored waveform overview for one track's source file, if file-backed.
pub fn overview_for(track: &Track) -> Option<Vec<[u8; 4]>> {
    match &track.source {
        Source::File(path) => opendj_engine::cache::overview(path),
        _ => None,
    }
}

/// Builds the Library list record for one track with stored features (if any).
pub fn library_track(
    track: &Track,
    features: Option<&TrackFeatures>,
    analysis_status: AnalysisStatus,
) -> LibraryTrack {
    match features {
        Some(features) => LibraryTrack {
            track_id: track.id,
            title: features
                .title
                .clone()
                .or_else(|| metadata_identity(&track.title))
                .unwrap_or_else(|| display_title(track)),
            artist: features
                .artist
                .clone()
                .or_else(|| metadata_identity(&track.artist)),
            album: features
                .album
                .clone()
                .or_else(|| metadata_identity(&track.album)),
            duration: features.duration,
            bpm: features.bpm,
            key: features.key.clone(),
            energy_rating: features.energy_rating,
            analysis_status,
        },
        None => LibraryTrack {
            track_id: track.id,
            title: display_title(track),
            artist: metadata_identity(&track.artist),
            album: metadata_identity(&track.album),
            duration: track.duration,
            bpm: track.bpm,
            key: track.key.clone(),
            energy_rating: None,
            analysis_status,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::metadata_identity;

    #[test]
    fn metadata_identity_trims_and_maps_blank_to_unknown() {
        assert_eq!(metadata_identity("  token-a  "), Some("token-a".into()));
        assert_eq!(metadata_identity(""), None);
        assert_eq!(metadata_identity("   \t"), None);
    }
}
