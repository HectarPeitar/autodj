//! Pure wrapper around openDJ's phrase-aware mix plan (`automix_phrases`).

use autodj_protocol::{
    MixPlan, MixPlanFallbackReason, MixPlanStart, PhraseFeatures, TrackFeatures,
};
use opendj_app_core::automix_phrases;
use opendj_engine::Track;

/// openDJ Automix's Phrases length: 16 bars when no phrase plan fits and the
/// tempos can beat-match, otherwise 15 seconds.
const FALLBACK_BARS: f64 = 16.0;
const NO_MATCH_SECONDS: f64 = 15.0;
/// openDJ's default tempo fader range, the limit for beat-matching a pair.
const MAX_BEATMATCH_TEMPO_DIFF: f64 = 0.08;

/// Why openDJ's phrase plan could not be used for a pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MixPlanFallback {
    pub reason: MixPlanFallbackReason,
    pub message: String,
}

pub(crate) fn beat_matchable(outgoing_bpm: f64, incoming_bpm: f64) -> bool {
    outgoing_bpm.is_finite()
        && incoming_bpm.is_finite()
        && outgoing_bpm > 0.0
        && incoming_bpm > 0.0
        && (outgoing_bpm / incoming_bpm - 1.0).abs() <= MAX_BEATMATCH_TEMPO_DIFF
}

/// Computes openDJ's phrase-aware plan for `from` mixing into `to`, with
/// Automix's 16-bar / 15-second fallback when no phrase plan fits.
/// Pure: reads stored track and feature data only, never audio or playback state.
pub fn compute(
    from: &Track,
    from_features: &TrackFeatures,
    to: &Track,
    to_features: &TrackFeatures,
) -> Result<MixPlan, MixPlanFallback> {
    let from_phrases = automix_phrases::of(from);
    let to_phrases = automix_phrases::of(to);
    let in_point = automix_phrases::in_point(to, &to_phrases, to_features.sound_start);
    if let Some(plan) = automix_phrases::plan(
        from,
        &from_phrases,
        from_features.sound_end,
        to,
        &to_phrases,
        in_point,
        None,
    ) {
        return Ok(MixPlan {
            start: plan.start,
            end: plan.end,
            swap: plan.swap,
            from: match plan.from {
                automix_phrases::Start::Outro => MixPlanStart::Outro,
                automix_phrases::Start::Phrase => MixPlanStart::Phrase,
                automix_phrases::Start::Imported => MixPlanStart::Imported,
                automix_phrases::Start::Paired => MixPlanStart::Paired,
            },
            in_point,
            from_phrase: phrase_at(&from_features.phrases, plan.start, 1e-3),
            to_phrase: phrase_at(&to_features.phrases, in_point, 1e-3),
        });
    }
    fallback_plan(from, from_features, to_features)
}

fn fallback_plan(
    from: &Track,
    from_features: &TrackFeatures,
    to_features: &TrackFeatures,
) -> Result<MixPlan, MixPlanFallback> {
    let sound_end = if from_features.sound_end.is_finite() && from_features.sound_end > 0.0 {
        from_features.sound_end.min(from.duration)
    } else {
        from.duration
    };
    let (start, end, from_kind) = if beat_matchable(from_features.bpm, to_features.bpm) {
        let bar = 4.0 * from.beat_length();
        let length = FALLBACK_BARS * bar;
        let target = sound_end - length;
        let start = (from.first_beat
            + ((target - from.first_beat) / bar).floor() * bar)
        .max(0.0);
        (start, (start + length).min(sound_end), MixPlanStart::Bars)
    } else {
        let start = (sound_end - NO_MATCH_SECONDS).max(0.0);
        (
            start,
            (start + NO_MATCH_SECONDS).min(sound_end),
            MixPlanStart::Seconds,
        )
    };
    let in_point = if to_features.sound_start.is_finite() {
        to_features.sound_start.max(0.0)
    } else {
        0.0
    };
    if !(start.is_finite()
        && end.is_finite()
        && end > start
        && in_point.is_finite()
        && (to_features.duration <= 0.0 || in_point < to_features.duration))
    {
        return Err(MixPlanFallback {
            reason: MixPlanFallbackReason::NoUsablePlan,
            message: format!("no phrase mix fits before the end of track {}", from.id),
        });
    }
    Ok(MixPlan {
        start,
        end,
        swap: None,
        from: from_kind,
        in_point,
        from_phrase: None,
        to_phrase: phrase_at(&to_features.phrases, in_point, 1e-3),
    })
}

/// The phrase of `phrases` sounding at `seconds`, within `tolerance`.
pub fn phrase_at(
    phrases: &[PhraseFeatures],
    seconds: f64,
    tolerance: f64,
) -> Option<PhraseFeatures> {
    phrases
        .iter()
        .filter(|phrase| phrase.start <= seconds + tolerance)
        .max_by(|a, b| a.start.total_cmp(&b.start))
        .cloned()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use autodj_protocol::{BeatGridFeatures, MixPlanStart, PhraseFeatures, TrackFeatures};
    use opendj_engine::track::{LibraryInfo, Marker, MarkerKind, Source, Track};

    use super::*;

    fn track(id: usize, duration: f64, phrases: &[(f64, &str)]) -> Track {
        let markers = phrases
            .iter()
            .map(|&(seconds, name)| Marker {
                kind: MarkerKind::Phrase,
                seconds,
                end: None,
                name: name.to_string(),
                color: None,
                detected: true,
            })
            .collect();
        Track {
            id,
            artist: String::new(),
            title: String::new(),
            album: String::new(),
            genre: String::new(),
            rating: 0,
            bpm: 120.0,
            key: "8A".into(),
            duration,
            first_beat: 0.0,
            grid: Default::default(),
            source: Source::Synth { seed: 0 },
            waveform: Arc::default(),
            audio: None,
            cover: None,
            info: LibraryInfo {
                markers,
                ..LibraryInfo::default()
            },
        }
    }

    fn features(
        id: usize,
        duration: f64,
        sound_start: f64,
        phrases: &[(f64, &str)],
    ) -> TrackFeatures {
        TrackFeatures {
            track_id: id,
            title: None,
            bpm: 120.0,
            key: "8A".into(),
            artist: None,
            album: None,
            energy_rating: None,
            energy_score: None,
            energy_curve: Vec::new(),
            duration,
            sound_start,
            sound_end: duration,
            beat_grid: BeatGridFeatures::default(),
            phrases: phrases
                .iter()
                .enumerate()
                .map(|(index, &(start, kind))| PhraseFeatures {
                    start,
                    end: phrases.get(index + 1).map_or(duration, |&(next, _)| next),
                    kind: kind.to_string(),
                    energy: (index + 1) as u8,
                })
                .collect(),
            markers: Vec::new(),
            mix_in: 0.0,
            mix_points: Vec::new(),
        }
    }

    #[test]
    fn outro_plan_uses_outro_start_and_incoming_intro_length() {
        let phrases = [(0.0, "Intro"), (32.0, "Drop"), (160.0, "Outro")];
        let out = track(1, 192.0, &phrases);
        let out_features = features(1, 192.0, 0.0, &phrases);
        let inc_phrases = [(0.0, "Intro"), (32.0, "Drop")];
        let inc = track(2, 192.0, &inc_phrases);
        let inc_features = features(2, 192.0, 0.0, &inc_phrases);

        let plan = compute(&out, &out_features, &inc, &inc_features).expect("outro plan");
        assert_eq!((plan.start, plan.end), (160.0, 192.0));
        assert_eq!(plan.swap, None);
        assert_eq!(plan.from, MixPlanStart::Outro);
        assert_eq!(plan.in_point, 0.0);
        let from_phrase = plan.from_phrase.expect("outgoing phrase");
        assert_eq!((from_phrase.start, from_phrase.end), (160.0, 192.0));
        assert_eq!(
            (from_phrase.kind.as_str(), from_phrase.energy),
            ("Outro", 3)
        );
        let to_phrase = plan.to_phrase.expect("incoming phrase");
        assert_eq!((to_phrase.start, to_phrase.end), (0.0, 32.0));
        assert_eq!((to_phrase.kind.as_str(), to_phrase.energy), ("Intro", 1));
    }

    #[test]
    fn short_intro_caps_the_mix_length() {
        let phrases = [(0.0, "Intro"), (32.0, "Drop"), (160.0, "Outro")];
        let out = track(1, 192.0, &phrases);
        let out_features = features(1, 192.0, 0.0, &phrases);
        let inc_phrases = [(0.0, "Intro"), (16.0, "Drop")];
        let inc = track(2, 192.0, &inc_phrases);
        let inc_features = features(2, 192.0, 0.0, &inc_phrases);

        let plan = compute(&out, &out_features, &inc, &inc_features).expect("short intro plan");
        assert_eq!((plan.start, plan.end), (160.0, 176.0));
        assert_eq!(plan.from, MixPlanStart::Outro);
    }

    #[test]
    fn phrase_start_and_bass_swap_are_reported() {
        let phrases = [(0.0, "Intro"), (128.0, "Outro"), (144.0, "Breakdown")];
        let out = track(1, 192.0, &phrases);
        let out_features = features(1, 192.0, 0.0, &phrases);
        let inc_phrases = [(0.0, "Intro"), (32.0, "Drop")];
        let inc = track(2, 192.0, &inc_phrases);
        let inc_features = features(2, 192.0, 0.0, &inc_phrases);

        let plan = compute(&out, &out_features, &inc, &inc_features).expect("swap plan");
        assert_eq!(
            (plan.start, plan.end, plan.swap),
            (128.0, 160.0, Some(144.0))
        );
        assert_eq!(plan.from, MixPlanStart::Outro);
        assert_eq!(plan.from_phrase.expect("outgoing phrase").kind, "Outro");
    }

    #[test]
    fn phrase_start_is_used_when_no_outro_fits() {
        let phrases = [(0.0, "Intro"), (32.0, "Drop"), (144.0, "Chorus")];
        let out = track(1, 192.0, &phrases);
        let out_features = features(1, 192.0, 0.0, &phrases);
        let inc = track(2, 192.0, &[]);
        let inc_features = features(2, 192.0, 0.0, &[]);

        let plan = compute(&out, &out_features, &inc, &inc_features).expect("phrase plan");
        assert_eq!((plan.start, plan.end), (144.0, 192.0));
        assert_eq!(plan.from, MixPlanStart::Phrase);
        assert_eq!(plan.from_phrase.expect("outgoing phrase").kind, "Chorus");
        assert_eq!(plan.to_phrase, None);
    }

    #[test]
    fn imported_fade_start_point_is_used() {
        let phrases = [(0.0, "Intro"), (32.0, "Drop"), (160.0, "Outro")];
        let mut out = track(1, 192.0, &phrases);
        out.info.markers.push(Marker {
            kind: MarkerKind::Automix,
            seconds: 170.0,
            end: None,
            name: "fadeStart".into(),
            color: None,
            detected: false,
        });
        let out_features = features(1, 192.0, 0.0, &phrases);
        let inc_phrases = [(0.0, "Intro"), (32.0, "Drop")];
        let inc = track(2, 192.0, &inc_phrases);
        let inc_features = features(2, 192.0, 0.0, &inc_phrases);

        let plan = compute(&out, &out_features, &inc, &inc_features).expect("imported plan");
        assert_eq!((plan.start, plan.end), (170.0, 192.0));
        assert_eq!(plan.from, MixPlanStart::Imported);
        assert_eq!(plan.from_phrase.expect("outgoing phrase").kind, "Outro");
    }

    #[test]
    fn incoming_cue_uses_sound_start_bar_line_and_reports_incoming_phrase() {
        let phrases = [(0.0, "Intro"), (32.0, "Drop"), (160.0, "Outro")];
        let out = track(1, 192.0, &phrases);
        let out_features = features(1, 192.0, 0.0, &phrases);
        let inc_phrases = [(0.0, "Intro"), (32.0, "Drop")];
        let inc = track(2, 192.0, &inc_phrases);
        let inc_features = features(2, 192.0, 9.1, &inc_phrases);

        let plan = compute(&out, &out_features, &inc, &inc_features).expect("bar line plan");
        assert_eq!(plan.in_point, 8.0);
        assert_eq!((plan.start, plan.end), (160.0, 184.0));
        let to_phrase = plan.to_phrase.expect("incoming phrase");
        assert_eq!((to_phrase.start, to_phrase.kind.as_str()), (0.0, "Intro"));
    }

    #[test]
    fn no_fitting_phrase_uses_automix_bar_fallback() {
        let phrases = [(0.0, "Intro"), (184.0, "Outro")];
        let out = track(7, 192.0, &phrases);
        let out_features = features(7, 192.0, 0.0, &phrases);
        let inc_phrases = [(0.0, "Intro"), (32.0, "Drop")];
        let inc = track(8, 192.0, &inc_phrases);
        let inc_features = features(8, 192.0, 0.0, &inc_phrases);

        let plan = compute(&out, &out_features, &inc, &inc_features).expect("bar fallback plan");
        assert_eq!(plan.from, MixPlanStart::Bars);
        assert_eq!((plan.start, plan.end), (160.0, 192.0));
        assert_eq!(plan.from_phrase, None);
    }

    #[test]
    fn short_outro_between_phrase_boundaries_uses_16_bar_fallback() {
        let out_phrases = [
            (0.0, "Intro"),
            (29.241815740411933, "Drop"),
            (89.24181574041194, "Build"),
            (109.24181574041194, "Chorus"),
            (123.78727028586648, "Drop"),
            (181.96908846768466, "Build"),
            (211.05999755859375, "Drop"),
            (272.8781793767756, "Breakdown"),
            (289.2418157404119, "Chorus"),
            (305.60545210404825, "Drop"),
            (392.8781793767756, "Outro"),
        ];
        let mut out = track(17, 405.629, &out_phrases);
        out.bpm = 132.0;
        out.first_beat = 0.1509066495028435;
        let mut out_features = features(17, 405.629, 0.1509066495028435, &out_phrases);
        out_features.bpm = 132.0;
        out_features.sound_end = 405.49;
        let inc = track(29, 189.571, &[(0.0, "Intro"), (30.368751525878906, "Drop")]);
        let mut inc_features = features(
            29,
            189.571,
            0.035,
            &[(0.0, "Intro"), (30.368751525878906, "Drop")],
        );
        inc_features.bpm = 128.0;

        let plan = compute(&out, &out_features, &inc, &inc_features).expect("16 bar plan");
        assert_eq!(plan.from, MixPlanStart::Bars);
        assert_eq!(plan.in_point, 0.035);
        assert_eq!(plan.from_phrase, None);
        assert!((plan.start - 374.6963611949574).abs() < 1e-6, "start {}", plan.start);
        assert!((plan.end - 403.78727028586644).abs() < 1e-6, "end {}", plan.end);
    }

    #[test]
    fn no_match_uses_15_second_fallback() {
        let out_phrases = [(0.0, "Intro"), (184.0, "Outro")];
        let out = track(7, 192.0, &out_phrases);
        let out_features = features(7, 192.0, 0.0, &out_phrases);
        let inc = track(8, 192.0, &[]);
        let mut inc_features = features(8, 192.0, 0.0, &[]);
        inc_features.bpm = 150.0;

        let plan = compute(&out, &out_features, &inc, &inc_features).expect("15s plan");
        assert_eq!(plan.from, MixPlanStart::Seconds);
        assert_eq!((plan.start, plan.end), (177.0, 192.0));
    }
}
