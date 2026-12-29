use std::sync::Arc;

use autodj_protocol::{
    BeatGridFeatures, BeatMarker, MarkerFeatures, MixPoint, PhraseFeatures, TrackFeatures,
};
use opendj_app_core::automix_phrases;
use opendj_engine::BeatGrid;
use opendj_engine::analysis::{Analyser, TempoHint};
use opendj_engine::beatphase;
use opendj_engine::decode::Decoder;
use opendj_engine::phrases::{self, Phrase};
use opendj_engine::track::{Marker, MarkerKind, Source, Track};

/// Waveform peak threshold openDJ uses to find where a track's sound starts and ends.
const SILENCE: u8 = 8;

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

/// Decodes and analyses one Library track on the worker thread, reporting progress from 0 to 1.
pub fn analyse_track(track: &Track, report: impl FnMut(f64)) -> Result<AnalysedTrack, String> {
    let Source::File(path) = &track.source else {
        return Err("not a file".into());
    };
    let mut progress = Progress { report, last: -1.0 };
    progress.set(0.0);

    let detected_key = key_is_detected(track);
    let hint = TempoHint {
        bpm: (track.bpm > 0.0 && !track.info.grid_analysed).then_some(track.bpm),
        genre: track.genre.clone(),
        mode: track.info.grid_mode(),
    };
    let decoder = Decoder::open(path)?;
    let expected_seconds = decoder
        .seconds()
        .or_else(|| (track.duration > 0.0).then_some(track.duration))
        .unwrap_or(300.0);
    let mut analyser: Option<Analyser> = None;
    let mut fed = 0usize;
    let mut expected_frames = 0usize;
    let audio = decoder.run(|audio| {
        if analyser.is_none() {
            let rate = audio.sample_rate.max(1);
            expected_frames = ((expected_seconds * f64::from(rate)).round() as usize).max(1);
            analyser = Some(Analyser::new(rate, expected_frames));
        }
        let a = analyser.as_mut().expect("analyser initialized");
        for chunk in audio.decoded_chunks().skip(fed) {
            a.feed(chunk);
            fed += 1;
        }
        progress.set(audio.decoded() as f64 / expected_frames as f64 * 0.9);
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
    if let Some(start) = beatphase::standard_pickup(&audio, &analysis.grid) {
        let bpm = analysis.grid.bpm_at(start);
        let meter = analysis.grid.beats_per_bar();
        analysis.grid = BeatGrid::constant(bpm, start)
            .with_beats_per_bar(meter)
            .starting_at(start);
        analysis.bpm = bpm;
        analysis.first_beat = start;
    }
    progress.set(0.95);

    let mut updated = track.clone();
    match analysis.key {
        Some(key) if detected_key => {
            updated.info.key_detected = Some(true);
            updated.key = key.camelot();
        }
        _ => {
            if !track.key.is_empty() && updated.info.key_detected.is_none() {
                updated.info.key_detected = Some(detected_key);
            }
        }
    }
    if let Some(energy) = &analysis.energy {
        updated.info.energy = Some(energy.score);
        updated.info.loudness_range = energy.range;
    }
    if let Some(loudness) = analysis.loudness {
        updated.info.lufs = Some(loudness.lufs);
    }
    let grid_replaceable =
        !track.info.grid_locked && (!track.info.fixed_grid || track.info.grid_analysed);
    if grid_replaceable {
        if !analysis.grid.is_empty() {
            updated.set_grid(analysis.grid.clone());
        } else {
            updated.bpm = analysis.bpm;
            updated.first_beat = analysis.first_beat;
        }
        updated.info.grid_unsure = analysis.grid_unsure;
        updated.info.grid_from = "analysis".into();
    }
    updated.duration = audio.duration();
    let energy_rating = analysis.energy.as_ref().map(|energy| energy.rating());
    let energy_score = analysis
        .energy
        .as_ref()
        .map(|energy| f64::from(energy.score));
    let energy_curve = analysis
        .energy
        .as_ref()
        .map(|energy| energy.curve.clone())
        .unwrap_or_default();
    updated.waveform = Arc::new(analysis.waveform);

    let sound_start = sound_start(&updated).unwrap_or(0.0);
    let sound_end = sound_end(&updated);
    let imported_phrases = phrases::imported(&updated);
    let detected_phrases = if imported_phrases {
        Vec::new()
    } else {
        phrases::detect(&updated)
    };
    let phrase_markers = if imported_phrases {
        Vec::new()
    } else {
        let markers = phrases::to_markers(&detected_phrases, updated.duration);
        updated.info.markers = phrases::with_phrases(&updated.info.markers, markers.clone());
        markers
    };
    updated
        .info
        .markers
        .retain(|marker| marker.kind != MarkerKind::Key);

    let phrases_for_points: Vec<Phrase> = if imported_phrases {
        automix_phrases::of(&updated)
    } else {
        detected_phrases.clone()
    };
    let mix_in = automix_phrases::in_point(&updated, &phrases_for_points, sound_start);
    let phrase_features = if !detected_phrases.is_empty() {
        detected_phrases
            .iter()
            .enumerate()
            .map(|(index, phrase)| PhraseFeatures {
                start: phrase.start,
                end: detected_phrases
                    .get(index + 1)
                    .map_or(updated.duration, |next| next.start),
                kind: phrase.kind.name().to_string(),
                energy: phrase.energy,
            })
            .collect()
    } else {
        updated
            .info
            .markers
            .iter()
            .filter(|marker| marker.kind == MarkerKind::Phrase)
            .map(|marker| PhraseFeatures {
                start: marker.seconds,
                end: marker.end.unwrap_or(updated.duration),
                kind: marker.name.clone(),
                energy: 0,
            })
            .collect()
    };
    let mut mix_points: Vec<MixPoint> = updated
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
    let markers = updated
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
    let grid = updated.beat_grid();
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
    let features = TrackFeatures {
        track_id: updated.id,
        bpm: updated.bpm,
        key: updated.key.clone(),
        energy_rating,
        energy_score,
        energy_curve,
        duration: updated.duration,
        sound_start,
        sound_end,
        beat_grid,
        phrases: phrase_features,
        markers,
        mix_in,
        mix_points,
    };
    updated.waveform = Arc::default();
    updated.audio = None;
    progress.set(1.0);
    Ok(AnalysedTrack {
        track: updated,
        phrase_markers,
        features,
    })
}

fn key_is_detected(track: &Track) -> bool {
    let Source::File(path) = &track.source else {
        return false;
    };
    if track.key.is_empty() {
        return true;
    }
    match track.info.key_detected {
        Some(detected) => detected,
        None => opendj_engine::scan::read_key(path).is_empty(),
    }
}

fn sound_start(track: &Track) -> Option<f64> {
    let waveform = &track.waveform;
    let bins = waveform.levels.first()?;
    let rate = waveform.bins_per_second;
    if rate <= 0.0 {
        return None;
    }
    match bins.iter().position(|bin| bin[3] >= SILENCE) {
        Some(index) => Some(index as f64 / rate),
        None if bins.len() as f64 / rate >= track.duration - 0.5 => Some(0.0),
        None => None,
    }
}

fn sound_end(track: &Track) -> f64 {
    let waveform = &track.waveform;
    let Some(bins) = waveform.levels.first() else {
        return track.duration;
    };
    let rate = waveform.bins_per_second;
    if rate <= 0.0 || (bins.len() as f64 / rate) < track.duration - 0.5 {
        return track.duration;
    }
    match bins.iter().rposition(|bin| bin[3] >= SILENCE) {
        Some(index) => ((index + 1) as f64 / rate).min(track.duration),
        None => track.duration,
    }
}
