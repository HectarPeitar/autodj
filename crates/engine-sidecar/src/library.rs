//! Library track metadata and status helpers.

use autodj_protocol::{AnalysisStatus, LibraryTrack, TrackFeatures};
use opendj_engine::Track;
use opendj_engine::cover::{self, Cover};
use opendj_engine::track::{Source, Waveform};

/// Summary slices stored per second of track; enough for several waveform bars per beat.
pub const WAVEFORM_SUMMARY_RATE: f64 = 32.0;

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

/// Builds the waveform summary for one track from openDJ's cached analysis, if file-backed.
pub fn waveform_for(track: &Track) -> Option<Vec<[u8; 8]>> {
    match &track.source {
        Source::File(path) => {
            let analysis = opendj_engine::cache::load(path)?;
            let slices = waveform_summary(&analysis.waveform, track.duration);
            (!slices.is_empty()).then_some(slices)
        }
        _ => None,
    }
}

/// Downsample a track's waveform into openDJ `WaveformBin` slices at [`WAVEFORM_SUMMARY_RATE`].
pub fn waveform_summary(waveform: &Waveform, duration: f64) -> Vec<[u8; 8]> {
    let Some(finest) = waveform.levels.first().filter(|level| !level.is_empty()) else {
        return Vec::new();
    };
    let duration = if duration.is_finite() && duration > 0.0 {
        duration
    } else if waveform.bins_per_second.is_finite() && waveform.bins_per_second > 0.0 {
        finest.len() as f64 / waveform.bins_per_second
    } else {
        return Vec::new();
    };
    let count = ((duration * WAVEFORM_SUMMARY_RATE).ceil() as usize).max(1);
    let power = |b: u8| (f32::from(b) / 255.0).powi(4);
    let unpower = |p: f32| (p.sqrt().sqrt() * 255.0).round().clamp(0.0, 255.0) as u8;
    (0..count)
        .map(|i| {
            let from = i * finest.len() / count;
            let to = ((i + 1) * finest.len() / count)
                .max(from + 1)
                .min(finest.len());
            let part = &finest[from..to];
            let peak = |k: usize| part.iter().map(|bin| bin[k]).max().unwrap_or(0);
            let rms = |k: usize| {
                let mean = part.iter().map(|bin| power(bin[k])).sum::<f32>() / part.len() as f32;
                unpower(mean)
            };
            [
                peak(0),
                peak(1),
                peak(2),
                peak(3),
                rms(4),
                rms(5),
                rms(6),
                rms(7),
            ]
        })
        .collect()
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
