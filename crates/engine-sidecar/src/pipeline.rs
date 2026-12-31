//! openDJ-aligned analysis pipeline shared by the Engine worker and tools.

use std::sync::Arc;

use autodj_protocol::{
    BeatGridFeatures, BeatMarker, MarkerFeatures, MixPoint, PhraseFeatures, TrackFeatures,
};
use opendj_app_core::automix_phrases;
use opendj_engine::BeatGrid;
use opendj_engine::analysis::{Analyser, Analysis, TempoHint};
use opendj_engine::beatphase;
use opendj_engine::cache;
use opendj_engine::decode::Decoder;
use opendj_engine::loader;
use opendj_engine::phrases::{self, Phrase};
use opendj_engine::track::{Marker, MarkerKind, Source, Track, Waveform};

/// Waveform peak threshold openDJ uses to find where a track's sound starts and ends.
pub const SILENCE: u8 = 8;

pub struct AnalysedTrack {
    pub track: Track,
    pub phrase_markers: Vec<Marker>,
    pub features: TrackFeatures,
}

struct Progress<F> {
    report: F,
    last: f64,
}

impl<F: FnMut(f64)> Progress<F> {
    fn set(&mut self, value: f64) {
        let value = value.clamp(0.0, 1.0);
        if self.last < 0.0 || value - self.last >= 0.05 || (value >= 1.0 && self.last < 1.0) {
            self.last = value;
            (self.report)(value);
        }
    }
}

/// Decodes and analyses one Library track like openDJ's `loader::analyse_file`
/// (without a stale cache), reporting progress from 0 to 1.
pub fn analyse_track(
    track: &Track,
    fresh: bool,
    report: impl FnMut(f64),
) -> Result<AnalysedTrack, String> {
    let Source::File(path) = &track.source else {
        return Err("not a file".into());
    };
    let mut progress = Progress { report, last: -1.0 };
    progress.set(0.0);

    let mut base = track.clone();
    if fresh && base.info.grid_analysed && !base.info.grid_locked {
        base.info.fixed_grid = false;
        base.grid = BeatGrid::default();
    }
    let hint = TempoHint {
        bpm: (base.bpm > 0.0 && !base.info.grid_analysed && !fresh).then_some(base.bpm),
        genre: base.genre.clone(),
        mode: base.info.grid_mode(),
    };
    let decoder = Decoder::open(path)?;
    let mut analyser: Option<Analyser> = None;
    let mut fed = 0usize;
    let audio = decoder.run(|audio| {
        if analyser.is_none() {
            analyser = Some(Analyser::new(audio.sample_rate, audio.len()));
        }
        let a = analyser.as_mut().expect("analyser initialized");
        for chunk in audio.decoded_chunks().skip(fed) {
            a.feed(chunk);
            fed += 1;
        }
        let total = audio.len().max(1) as f64;
        progress.set(audio.decoded() as f64 / total * 0.9);
        true
    })?;
    if let Some(a) = analyser.as_mut() {
        for chunk in audio.decoded_chunks().skip(fed) {
            a.feed(chunk);
        }
    }
    let mut analysis = analyser
        .ok_or_else(|| "no audio decoded".to_string())?
        .finish(hint);
    // Same quiet-pickup move as openDJ's start_after_quiet_pickup.
    if let Some(start) = beatphase::standard_pickup(&audio, &analysis.grid) {
        let bpm = analysis.grid.bpm_at(start);
        let meter = analysis.grid.beats_per_bar();
        analysis.grid = BeatGrid::constant(bpm, start)
            .with_beats_per_bar(meter)
            .starting_at(start);
        analysis.bpm = bpm;
        analysis.first_beat = start;
    }
    progress.set(0.9);
    cache::store(path, &analysis);

    // Hand the post-processing (Beat This!, key changes, phrases, grid/key
    // markers) to openDJ's loader so the Engine's features stay comparable
    // to openDJ's own analysis of the same file.
    let imported_phrases = phrases::imported(&base);
    // Fresh analysis has already replaced openDJ's cache above, so loader reads
    // that result instead of decoding the file a second time.
    let mut updated = loader::analyse_file(&base, false)?;
    updated.waveform = Arc::new(analysis.waveform.clone());
    progress.set(0.95);

    let phrase_markers = if imported_phrases {
        Vec::new()
    } else {
        updated
            .info
            .markers
            .iter()
            .filter(|marker| marker.kind == MarkerKind::Phrase && marker.detected)
            .cloned()
            .collect()
    };
    let features = features_from(&updated, &analysis);
    updated.waveform = Arc::default();
    progress.set(1.0);
    Ok(AnalysedTrack {
        track: updated,
        phrase_markers,
        features,
    })
}

/// Fresh openDJ analysis for fixture recording, with the full-detail waveform.
pub fn analyse_fresh(track: &Track) -> Result<(Track, Analysis), String> {
    let Source::File(path) = &track.source else {
        return Err("not a file".into());
    };
    let analysed = loader::analyse_file(track, true)?;
    let mut analysis =
        cache::load(path).ok_or_else(|| format!("{}: no cached analysis", path.display()))?;
    cache::restore_file_waveform_detail(&mut analysis, path)?;
    Ok((analysed, analysis))
}

fn features_from(track: &Track, analysis: &Analysis) -> TrackFeatures {
    let sound_start = sound_start(&analysis.waveform);
    let sound_end = sound_end(&analysis.waveform, track.duration);
    let imported_phrases = phrases::imported(track);
    let detected_phrases: Vec<Phrase> = if imported_phrases {
        Vec::new()
    } else {
        phrases::detect(track)
    };
    let phrases_for_points: Vec<Phrase> = if imported_phrases {
        automix_phrases::of(track)
    } else {
        detected_phrases.clone()
    };
    let mix_in = automix_phrases::in_point(track, &phrases_for_points, sound_start);
    let phrase_features = if !detected_phrases.is_empty() {
        detected_phrases
            .iter()
            .enumerate()
            .map(|(index, phrase)| PhraseFeatures {
                start: phrase.start,
                end: detected_phrases
                    .get(index + 1)
                    .map_or(track.duration, |next| next.start),
                kind: phrase.kind.name().to_string(),
                energy: phrase.energy,
            })
            .collect()
    } else {
        track
            .info
            .markers
            .iter()
            .filter(|marker| marker.kind == MarkerKind::Phrase)
            .map(|marker| PhraseFeatures {
                start: marker.seconds,
                end: marker.end.unwrap_or(track.duration),
                kind: marker.name.clone(),
                energy: 0,
            })
            .collect()
    };
    let mut mix_points: Vec<MixPoint> = track
        .info
        .markers
        .iter()
        .filter(|marker| marker.kind == MarkerKind::Automix)
        .map(|marker| MixPoint {
            name: marker.name.clone(),
            seconds: marker.seconds,
        })
        .collect();
    mix_points.extend(
        phrases_for_points
            .iter()
            .filter(|phrase| phrase.start > 0.0)
            .map(|phrase| MixPoint {
                name: phrase.kind.name().to_string(),
                seconds: phrase.start,
            }),
    );
    mix_points.sort_by(|a, b| a.seconds.total_cmp(&b.seconds));
    let markers = track
        .info
        .markers
        .iter()
        .map(|marker| MarkerFeatures {
            kind: marker.kind.name().to_string(),
            seconds: marker.seconds,
            end: marker.end,
            name: marker.name.clone(),
            color: marker.color,
            detected: marker.detected,
        })
        .collect();
    let grid = track.beat_grid();
    let beat_grid = BeatGridFeatures {
        markers: grid
            .markers()
            .iter()
            .map(|marker| BeatMarker {
                seconds: marker.seconds,
                bpm: marker.bpm,
            })
            .collect(),
        beats_per_bar: grid.beats_per_bar(),
        start: grid.start(),
    };
    let (energy_rating, energy_score, energy_curve) = match &analysis.energy {
        Some(energy) => (
            Some(energy.rating()),
            Some(f64::from(energy.score)),
            energy.curve.clone(),
        ),
        None => (None, None, Vec::new()),
    };
    TrackFeatures {
        track_id: track.id,
        title: crate::library::metadata_identity(&track.title),
        bpm: track.bpm,
        key: track.key.clone(),
        artist: artist_identity(&track.artist),
        album: crate::library::metadata_identity(&track.album),
        energy_rating,
        energy_score,
        energy_curve,
        duration: track.duration,
        sound_start,
        sound_end,
        beat_grid,
        phrases: phrase_features,
        markers,
        mix_in,
        mix_points,
    }
}

/// Trims the artist tag and maps missing or blank metadata to unknown (`None`).
/// Mirrors `blood/brain/protocol.blood` `normalize_artist`; keep both rules aligned.
fn artist_identity(artist: &str) -> Option<String> {
    let trimmed = artist.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// First audible slice of `waveform`, or 0 when there is none.
pub fn sound_start(waveform: &Waveform) -> f64 {
    let Some(bins) = waveform.levels.first() else {
        return 0.0;
    };
    let rate = waveform.bins_per_second;
    if rate <= 0.0 {
        return 0.0;
    }
    match bins.iter().position(|bin| bin[3] >= SILENCE) {
        Some(index) => index as f64 / rate,
        None => 0.0,
    }
}

/// End of the last audible slice of `waveform`, or `duration`.
pub fn sound_end(waveform: &Waveform, duration: f64) -> f64 {
    let Some(bins) = waveform.levels.first() else {
        return duration;
    };
    let rate = waveform.bins_per_second;
    if rate <= 0.0 || (bins.len() as f64 / rate) < duration - 0.5 {
        return duration;
    }
    match bins.iter().rposition(|bin| bin[3] >= SILENCE) {
        Some(index) => ((index + 1) as f64 / rate).min(duration),
        None => duration,
    }
}

#[cfg(test)]
mod tests {
    use super::artist_identity;

    #[test]
    fn artist_identity_trims_and_maps_blank_to_unknown() {
        assert_eq!(artist_identity("  token-a  "), Some("token-a".into()));
        assert_eq!(artist_identity(""), None);
        assert_eq!(artist_identity("   \t"), None);
    }
}
