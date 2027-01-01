//! The armed transition driver: when to start the mix, how far it has run,
//! and how a requested plan falls back to the Default fade.
//!
//! Pure state and deadline logic: the playback layer drives openDJ's deck
//! and mixer controls from these decisions and supplies the outgoing
//! playback position.

use autodj_protocol::{
    ArmMode, MixPlan, MixPlanFallbackReason, MixPlanStart, PhraseFeatures, TrackFeatures,
};

use crate::mix_plan::phrase_at;

/// Default fade used when no phrase plan is armed.
pub const DEFAULT_FADE_SECONDS: f64 = 2.0;
/// Minimum outgoing position change between progress events.
pub const PROGRESS_EVENT_INTERVAL_SECONDS: f64 = 0.1;
const PLAN_TOLERANCE_SECONDS: f64 = 1e-3;
/// openDJ's default tempo fader range, the limit for beat-matching a pair.
const MAX_BEATMATCH_TEMPO_DIFF: f64 = 0.08;

/// A transition plan resolved to outgoing and incoming track seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct TransitionPlan {
    pub mode: ArmMode,
    /// Outgoing track seconds where the incoming track starts mixing in.
    pub start: f64,
    /// Outgoing track seconds where the mix ends.
    pub end: f64,
    /// Outgoing track seconds of the bass swap, if any.
    pub swap: Option<f64>,
    /// Incoming track seconds where its playback starts.
    pub in_point: f64,
    /// Whether the incoming deck should beat-match the outgoing deck.
    pub beat_match: bool,
}

impl TransitionPlan {
    /// Default fade over the last [`DEFAULT_FADE_SECONDS`] of the outgoing track.
    pub fn default_fade(outgoing_duration: f64) -> Self {
        let duration = outgoing_duration.max(0.0);
        Self {
            mode: ArmMode::DefaultFade,
            start: (duration - DEFAULT_FADE_SECONDS).max(0.0),
            end: duration,
            swap: None,
            in_point: 0.0,
            beat_match: false,
        }
    }

    /// Default fade starting at the current outgoing position, for Next.
    pub fn immediate_default_fade(position: f64, outgoing_duration: f64) -> Self {
        let start = position.max(0.0);
        let duration = outgoing_duration.max(0.0);
        let end = (start + DEFAULT_FADE_SECONDS).min(duration.max(start + PLAN_TOLERANCE_SECONDS));
        Self {
            mode: ArmMode::DefaultFade,
            start,
            end,
            swap: None,
            in_point: 0.0,
            beat_match: false,
        }
    }

    fn progress_at(&self, outgoing_position: f64) -> f64 {
        let span = (self.end - self.start).max(PLAN_TOLERANCE_SECONDS);
        ((outgoing_position - self.start) / span).clamp(0.0, 1.0)
    }
}

/// What the Engine knows when resolving an arm request.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArmContext {
    pub outgoing_track_id: usize,
    pub incoming_track_id: usize,
    pub outgoing_duration: f64,
    pub incoming_duration: f64,
    pub outgoing_bpm: f64,
    pub incoming_bpm: f64,
    pub outgoing_analysed: bool,
    pub incoming_analysed: bool,
}

/// The effective transition to execute, with any fallback warning.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedArm {
    pub plan: TransitionPlan,
    pub mix_plan: Option<MixPlan>,
    pub warning: Option<String>,
    pub fallback_reason: Option<MixPlanFallbackReason>,
}

/// Validates a requested phrase plan and falls back to the Default fade when
/// analysis is missing or the plan does not fit the loaded tracks.
pub fn resolve_arm(requested_plan: Option<&MixPlan>, context: &ArmContext) -> ResolvedArm {
    if let Some(message) = missing_analysis_message(context) {
        return fallback(
            context.outgoing_duration,
            format!("{message}; using Default fade"),
            MixPlanFallbackReason::MissingFeatures,
        );
    }
    let Some(plan) = requested_plan else {
        return ResolvedArm {
            plan: TransitionPlan::default_fade(context.outgoing_duration),
            mix_plan: None,
            warning: None,
            fallback_reason: None,
        };
    };
    match validate_phrase_plan(plan, context.outgoing_duration, context.incoming_duration) {
        Ok(()) => ResolvedArm {
            plan: TransitionPlan {
                mode: ArmMode::PhrasePlan,
                start: plan.start,
                end: plan.end,
                swap: plan.swap,
                in_point: plan.in_point,
                beat_match: beat_matchable(context.outgoing_bpm, context.incoming_bpm),
            },
            mix_plan: Some(plan.clone()),
            warning: None,
            fallback_reason: None,
        },
        Err(reason) => fallback(
            context.outgoing_duration,
            format!("phrase plan is unusable ({reason}); using Default fade"),
            MixPlanFallbackReason::NoUsablePlan,
        ),
    }
}

fn fallback(outgoing_duration: f64, warning: String, reason: MixPlanFallbackReason) -> ResolvedArm {
    ResolvedArm {
        plan: TransitionPlan::default_fade(outgoing_duration),
        mix_plan: None,
        warning: Some(warning),
        fallback_reason: Some(reason),
    }
}

/// Message for one or more tracks without stored analysis, shared by the
/// mix-plan query and arm/next resolution.
pub fn unanalysed_message(track_ids: &[usize]) -> Option<String> {
    match track_ids {
        [] => None,
        [track_id] => Some(format!("track {track_id} has not been analysed")),
        ids => {
            let ids: Vec<String> = ids.iter().map(usize::to_string).collect();
            Some(format!("tracks {} have not been analysed", ids.join(", ")))
        }
    }
}

fn missing_analysis_message(context: &ArmContext) -> Option<String> {
    let mut missing = Vec::new();
    if !context.outgoing_analysed {
        missing.push(context.outgoing_track_id);
    }
    if !context.incoming_analysed && context.incoming_track_id != context.outgoing_track_id {
        missing.push(context.incoming_track_id);
    }
    unanalysed_message(&missing)
}

/// Resolves a Next request at `position` to a fresh transition. The chosen
/// boundary is the nearest outgoing phrase boundary at or after `position`
/// with the pair plan's mix length fitting before the outgoing track ends;
/// otherwise the immediate Default fade is used with a warning.
pub fn resolve_next(
    position: f64,
    context: &ArmContext,
    outgoing_features: Option<&TrackFeatures>,
    pair_plan: Option<&MixPlan>,
    plan_unavailable: Option<&str>,
) -> ResolvedArm {
    if let Some(message) = missing_analysis_message(context) {
        return next_fallback(
            position,
            context.outgoing_duration,
            format!("{message}; using Default fade"),
            MixPlanFallbackReason::MissingFeatures,
        );
    }
    let Some(pair) = pair_plan else {
        let reason = plan_unavailable.unwrap_or("no phrase mix plan is available");
        return next_fallback(
            position,
            context.outgoing_duration,
            format!("{reason}; using Default fade"),
            MixPlanFallbackReason::NoUsablePlan,
        );
    };
    let phrases = outgoing_features.map_or(&[][..], |features| features.phrases.as_slice());
    match next_phrase_plan(position, context, phrases, pair) {
        Ok(plan) => {
            match validate_phrase_plan(&plan, context.outgoing_duration, context.incoming_duration)
            {
                Ok(()) => ResolvedArm {
                    plan: TransitionPlan {
                        mode: ArmMode::PhrasePlan,
                        start: plan.start,
                        end: plan.end,
                        swap: plan.swap,
                        in_point: plan.in_point,
                        beat_match: beat_matchable(context.outgoing_bpm, context.incoming_bpm),
                    },
                    mix_plan: Some(plan),
                    warning: None,
                    fallback_reason: None,
                },
                Err(reason) => next_fallback(
                    position,
                    context.outgoing_duration,
                    format!("phrase plan is unusable ({reason}); using Default fade"),
                    MixPlanFallbackReason::NoUsablePlan,
                ),
            }
        }
        Err(reason) => next_fallback(
            position,
            context.outgoing_duration,
            format!("{reason}; using Default fade"),
            MixPlanFallbackReason::NoUsablePlan,
        ),
    }
}

fn next_fallback(
    position: f64,
    outgoing_duration: f64,
    warning: String,
    reason: MixPlanFallbackReason,
) -> ResolvedArm {
    ResolvedArm {
        plan: TransitionPlan::immediate_default_fade(position, outgoing_duration),
        mix_plan: None,
        warning: Some(warning),
        fallback_reason: Some(reason),
    }
}

fn next_phrase_plan(
    position: f64,
    context: &ArmContext,
    phrases: &[PhraseFeatures],
    pair: &MixPlan,
) -> Result<MixPlan, String> {
    let length = pair.end - pair.start;
    if !length.is_finite() || length <= 0.0 {
        return Err("phrase mix plan has no usable length".into());
    }
    let duration = context.outgoing_duration.max(0.0);
    let imported_start =
        matches!(pair.from, MixPlanStart::Imported | MixPlanStart::Paired).then_some(pair.start);
    let Some(start) = phrases
        .iter()
        .map(|phrase| phrase.start)
        .chain(imported_start)
        .filter(|&start| {
            start.is_finite()
                && start + PLAN_TOLERANCE_SECONDS >= position
                && start < duration - PLAN_TOLERANCE_SECONDS
        })
        .min_by(f64::total_cmp)
    else {
        return Err(format!(
            "no usable phrase boundary at or after {position:.2} s fits before the end of track {}",
            context.outgoing_track_id
        ));
    };
    if start + length > duration + PLAN_TOLERANCE_SECONDS {
        return Err(format!(
            "no usable phrase boundary at or after {position:.2} s fits before the end of track {}",
            context.outgoing_track_id
        ));
    }
    let end = start + length;
    let from = if (start - pair.start).abs() <= PLAN_TOLERANCE_SECONDS {
        pair.from
    } else {
        MixPlanStart::Phrase
    };
    Ok(MixPlan {
        start,
        end,
        swap: swap_point(phrases, start, end),
        from,
        in_point: pair.in_point,
        from_phrase: phrase_at(phrases, start, PLAN_TOLERANCE_SECONDS),
        to_phrase: pair.to_phrase.clone(),
    })
}

fn swap_point(phrases: &[PhraseFeatures], start: f64, end: f64) -> Option<f64> {
    let mid = (start + end) / 2.0;
    phrases
        .iter()
        .map(|phrase| phrase.start)
        .filter(|&point| {
            point > start + PLAN_TOLERANCE_SECONDS && point < end - PLAN_TOLERANCE_SECONDS
        })
        .min_by(|a, b| (a - mid).abs().total_cmp(&(b - mid).abs()))
}

fn validate_phrase_plan(
    plan: &MixPlan,
    outgoing_duration: f64,
    incoming_duration: f64,
) -> Result<(), String> {
    let finite = plan.start.is_finite() && plan.end.is_finite() && plan.in_point.is_finite();
    if !finite {
        return Err("mix points are not finite".into());
    }
    if plan.start < 0.0 {
        return Err("mix starts before the outgoing track".into());
    }
    if plan.end <= plan.start {
        return Err("mix ends before it starts".into());
    }
    if plan.end > outgoing_duration + PLAN_TOLERANCE_SECONDS {
        return Err("mix ends after the outgoing track".into());
    }
    if plan.in_point < 0.0 || plan.in_point >= incoming_duration {
        return Err("incoming cue is outside the incoming track".into());
    }
    if let Some(swap) = plan.swap
        && (!swap.is_finite() || swap <= plan.start || swap >= plan.end)
    {
        return Err("bass swap is outside the mix".into());
    }
    Ok(())
}

fn beat_matchable(outgoing_bpm: f64, incoming_bpm: f64) -> bool {
    outgoing_bpm.is_finite()
        && incoming_bpm.is_finite()
        && outgoing_bpm > 0.0
        && incoming_bpm > 0.0
        && (outgoing_bpm / incoming_bpm - 1.0).abs() <= MAX_BEATMATCH_TEMPO_DIFF
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverPhase {
    Waiting,
    Running,
    Finished,
}

/// What one driver tick asks the playback layer to do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DriverTick {
    pub started: bool,
    pub progress: f64,
    pub emit_progress: bool,
    pub finished: bool,
}

/// One armed or running transition, advanced from the outgoing position.
pub struct TransitionDriver {
    outgoing_track_id: Option<usize>,
    incoming_track_id: usize,
    plan: TransitionPlan,
    phase: DriverPhase,
    progress: f64,
    since_emit: f64,
}

impl TransitionDriver {
    pub fn new(
        outgoing_track_id: Option<usize>,
        incoming_track_id: usize,
        plan: TransitionPlan,
    ) -> Self {
        Self {
            outgoing_track_id,
            incoming_track_id,
            plan,
            phase: DriverPhase::Waiting,
            progress: 0.0,
            since_emit: 0.0,
        }
    }

    pub fn outgoing_track_id(&self) -> Option<usize> {
        self.outgoing_track_id
    }

    pub fn incoming_track_id(&self) -> usize {
        self.incoming_track_id
    }

    pub fn plan(&self) -> &TransitionPlan {
        &self.plan
    }

    pub fn phase(&self) -> DriverPhase {
        self.phase
    }

    /// Advances the driver from the outgoing deck's position in track
    /// seconds. The mix starts at `plan.start` and follows the outgoing
    /// deck, so pausing the deck holds the transition.
    pub fn update(
        &mut self,
        outgoing_position: f64,
        outgoing_playing: bool,
        dt: f64,
    ) -> DriverTick {
        match self.phase {
            DriverPhase::Finished => DriverTick {
                started: false,
                progress: 1.0,
                emit_progress: false,
                finished: false,
            },
            DriverPhase::Waiting => {
                if !outgoing_playing || outgoing_position + PLAN_TOLERANCE_SECONDS < self.plan.start
                {
                    return DriverTick {
                        started: false,
                        progress: 0.0,
                        emit_progress: false,
                        finished: false,
                    };
                }
                self.progress = self.plan.progress_at(outgoing_position);
                self.since_emit = 0.0;
                let finished = self.progress >= 1.0;
                self.phase = if finished {
                    DriverPhase::Finished
                } else {
                    DriverPhase::Running
                };
                DriverTick {
                    started: true,
                    progress: self.progress,
                    emit_progress: true,
                    finished,
                }
            }
            DriverPhase::Running => {
                let next = self.plan.progress_at(outgoing_position);
                self.progress = self.progress.max(next).clamp(0.0, 1.0);
                if self.progress >= 1.0 || !outgoing_playing {
                    self.progress = 1.0;
                    self.phase = DriverPhase::Finished;
                    return DriverTick {
                        started: false,
                        progress: 1.0,
                        emit_progress: true,
                        finished: true,
                    };
                }
                self.since_emit += dt.max(0.0);
                let emit_progress = self.since_emit >= PROGRESS_EVENT_INTERVAL_SECONDS;
                if emit_progress {
                    self.since_emit = 0.0;
                }
                DriverTick {
                    started: false,
                    progress: self.progress,
                    emit_progress,
                    finished: false,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use autodj_protocol::{ArmMode, MixPlan, MixPlanStart};

    use super::*;

    fn phrase_plan(start: f64, end: f64, in_point: f64) -> MixPlan {
        MixPlan {
            start,
            end,
            swap: Some((start + end) / 2.0),
            from: MixPlanStart::Outro,
            in_point,
            from_phrase: None,
            to_phrase: None,
        }
    }

    fn analysed_context() -> ArmContext {
        ArmContext {
            outgoing_track_id: 1_000_000,
            incoming_track_id: 1_000_001,
            outgoing_duration: 192.0,
            incoming_duration: 192.0,
            outgoing_bpm: 120.0,
            incoming_bpm: 120.0,
            outgoing_analysed: true,
            incoming_analysed: true,
        }
    }

    #[test]
    fn default_fade_starts_a_fade_before_the_track_end() {
        let plan = TransitionPlan::default_fade(180.0);
        assert_eq!(plan.mode, ArmMode::DefaultFade);
        assert_eq!((plan.start, plan.end), (178.0, 180.0));
        assert_eq!(plan.in_point, 0.0);
        assert_eq!(plan.in_point + (plan.end - plan.start), 2.0);
        assert_eq!(plan.swap, None);
        assert!(!plan.beat_match);

        let short = TransitionPlan::default_fade(1.0);
        assert_eq!((short.start, short.end), (0.0, 1.0));
    }

    #[test]
    fn immediate_fade_starts_at_the_current_position_and_fits_before_the_end() {
        let plan = TransitionPlan::immediate_default_fade(3.0, 8.0);
        assert_eq!(plan.mode, ArmMode::DefaultFade);
        assert_eq!((plan.start, plan.end), (3.0, 5.0));

        let late = TransitionPlan::immediate_default_fade(7.5, 8.0);
        assert_eq!((late.start, late.end), (7.5, 8.0));
    }

    #[test]
    fn missing_analysis_falls_back_to_default_fade_with_a_warning() {
        let mut context = analysed_context();
        context.incoming_analysed = false;
        let requested = phrase_plan(160.0, 192.0, 0.0);
        let resolved = resolve_arm(Some(&requested), &context);
        assert_eq!(resolved.plan.mode, ArmMode::DefaultFade);
        assert_eq!(resolved.plan, TransitionPlan::default_fade(192.0));
        assert_eq!(resolved.mix_plan, None);
        assert_eq!(
            resolved.fallback_reason,
            Some(MixPlanFallbackReason::MissingFeatures)
        );
        let warning = resolved.warning.expect("fallback warning");
        assert!(warning.contains("1000001"), "warning: {warning}");
        assert!(warning.contains("not been analysed"), "warning: {warning}");
        assert!(warning.contains("Default fade"), "warning: {warning}");

        let resolved = resolve_arm(None, &context);
        assert_eq!(resolved.plan.mode, ArmMode::DefaultFade);
        assert_eq!(
            resolved.fallback_reason,
            Some(MixPlanFallbackReason::MissingFeatures)
        );
        assert!(
            resolved.warning.is_some(),
            "missing analysis should warn even for default fade"
        );
    }

    #[test]
    fn analysed_pair_without_a_plan_arms_default_fade_without_a_warning() {
        let resolved = resolve_arm(None, &analysed_context());
        assert_eq!(resolved.plan.mode, ArmMode::DefaultFade);
        assert_eq!(resolved.plan, TransitionPlan::default_fade(192.0));
        assert_eq!(resolved.mix_plan, None);
        assert_eq!(resolved.warning, None);
    }

    #[test]
    fn valid_phrase_plan_arms_with_beat_matching() {
        let requested = phrase_plan(160.0, 192.0, 8.0);
        let resolved = resolve_arm(Some(&requested), &analysed_context());
        assert_eq!(resolved.plan.mode, ArmMode::PhrasePlan);
        assert_eq!((resolved.plan.start, resolved.plan.end), (160.0, 192.0));
        assert_eq!(resolved.plan.in_point, 8.0);
        assert_eq!(resolved.plan.swap, Some(176.0));
        assert!(resolved.plan.beat_match);
        assert_eq!(resolved.mix_plan, Some(requested.clone()));
        assert_eq!(resolved.warning, None);

        let mut far = analysed_context();
        far.incoming_bpm = 90.0;
        let resolved = resolve_arm(Some(&requested), &far);
        assert_eq!(resolved.plan.mode, ArmMode::PhrasePlan);
        assert!(!resolved.plan.beat_match);
    }

    #[test]
    fn unusable_phrase_plans_fall_back_to_default_fade_with_a_warning() {
        let cases = [
            ("starts after it ends", phrase_plan(180.0, 160.0, 0.0)),
            (
                "ends after the outgoing track",
                phrase_plan(160.0, 200.0, 0.0),
            ),
            ("starts negative", phrase_plan(-1.0, 10.0, 0.0)),
            (
                "cues past the incoming track",
                phrase_plan(160.0, 180.0, 200.0),
            ),
            ("has a NaN point", phrase_plan(f64::NAN, 180.0, 0.0)),
            (
                "has a swap outside the mix",
                MixPlan {
                    swap: Some(190.0),
                    ..phrase_plan(160.0, 180.0, 0.0)
                },
            ),
        ];
        for (case, requested) in cases {
            let resolved = resolve_arm(Some(&requested), &analysed_context());
            assert_eq!(
                resolved.plan.mode,
                ArmMode::DefaultFade,
                "{case}: should fall back"
            );
            assert_eq!(resolved.mix_plan, None, "{case}");
            assert_eq!(
                resolved.fallback_reason,
                Some(MixPlanFallbackReason::NoUsablePlan),
                "{case}"
            );
            let warning = resolved.warning.expect("warning");
            assert!(warning.contains("unusable"), "{case}: {warning}");
            assert!(warning.contains("Default fade"), "{case}: {warning}");
        }
    }

    fn next_features(track_id: usize, duration: f64, phrases: &[(f64, &str)]) -> TrackFeatures {
        TrackFeatures {
            track_id,
            title: None,
            bpm: 120.0,
            key: "8A".into(),
            artist: None,
            album: None,
            energy_rating: None,
            energy_score: None,
            energy_curve: Vec::new(),
            duration,
            sound_start: 0.0,
            sound_end: duration,
            beat_grid: autodj_protocol::BeatGridFeatures::default(),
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
    fn next_chooses_nearest_phrase_boundary_at_or_after_position() {
        let context = analysed_context();
        let outgoing = next_features(
            1_000_000,
            192.0,
            &[
                (0.0, "Intro"),
                (32.0, "Drop"),
                (64.0, "Chorus"),
                (160.0, "Outro"),
            ],
        );
        let pair = MixPlan {
            start: 160.0,
            end: 192.0,
            swap: None,
            from: MixPlanStart::Outro,
            in_point: 4.0,
            from_phrase: Some(PhraseFeatures {
                start: 160.0,
                end: 192.0,
                kind: "Outro".into(),
                energy: 3,
            }),
            to_phrase: Some(PhraseFeatures {
                start: 0.0,
                end: 32.0,
                kind: "Intro".into(),
                energy: 1,
            }),
        };

        let resolved = resolve_next(20.0, &context, Some(&outgoing), Some(&pair), None);
        assert_eq!(resolved.plan.mode, ArmMode::PhrasePlan);
        assert_eq!((resolved.plan.start, resolved.plan.end), (32.0, 64.0));
        assert_eq!(resolved.plan.in_point, 4.0);
        assert_eq!(resolved.plan.swap, None);
        assert!(resolved.plan.beat_match);
        assert_eq!(resolved.warning, None);
        let plan = resolved.mix_plan.expect("chosen phrase plan");
        assert_eq!((plan.start, plan.end), (32.0, 64.0));
        assert_eq!(plan.from, MixPlanStart::Phrase);
        let from_phrase = plan.from_phrase.expect("outgoing phrase");
        assert_eq!(
            (from_phrase.start, from_phrase.kind.as_str()),
            (32.0, "Drop")
        );
        assert_eq!(plan.to_phrase.expect("incoming phrase").kind, "Intro");

        let on_boundary = resolve_next(32.0, &context, Some(&outgoing), Some(&pair), None);
        assert_eq!((on_boundary.plan.start, on_boundary.plan.end), (32.0, 64.0));
        let past_boundary = resolve_next(32.5, &context, Some(&outgoing), Some(&pair), None);
        assert_eq!(
            (past_boundary.plan.start, past_boundary.plan.end),
            (64.0, 96.0)
        );
        let at_plan_start = resolve_next(130.0, &context, Some(&outgoing), Some(&pair), None);
        assert_eq!(
            (at_plan_start.plan.start, at_plan_start.plan.end),
            (160.0, 192.0)
        );
        assert_eq!(
            at_plan_start.mix_plan.expect("outro plan").from,
            MixPlanStart::Outro
        );
    }

    #[test]
    fn next_shifts_mix_length_and_swap_to_the_chosen_boundary() {
        let context = analysed_context();
        let outgoing = next_features(
            1_000_000,
            192.0,
            &[
                (0.0, "Intro"),
                (32.0, "Drop"),
                (40.0, "Breakdown"),
                (64.0, "Chorus"),
                (160.0, "Outro"),
            ],
        );
        let pair = MixPlan {
            start: 160.0,
            end: 176.0,
            swap: Some(168.0),
            from: MixPlanStart::Outro,
            in_point: 8.0,
            from_phrase: None,
            to_phrase: None,
        };

        let resolved = resolve_next(20.0, &context, Some(&outgoing), Some(&pair), None);
        assert_eq!(resolved.plan.mode, ArmMode::PhrasePlan);
        assert_eq!(
            (resolved.plan.start, resolved.plan.end, resolved.plan.swap),
            (32.0, 48.0, Some(40.0))
        );
        assert_eq!(resolved.plan.in_point, 8.0);
        let plan = resolved.mix_plan.expect("shifted phrase plan");
        assert_eq!(plan.from, MixPlanStart::Phrase);
        assert_eq!(plan.from_phrase.expect("outgoing phrase").kind, "Drop");
        assert_eq!(plan.to_phrase, None);
    }

    #[test]
    fn next_without_a_fitting_boundary_falls_back_to_immediate_default_fade() {
        let context = analysed_context();
        let outgoing = next_features(
            1_000_000,
            192.0,
            &[(0.0, "Intro"), (160.0, "Outro"), (184.0, "Breakdown")],
        );
        let pair = phrase_plan(160.0, 192.0, 0.0);

        let late = resolve_next(180.0, &context, Some(&outgoing), Some(&pair), None);
        assert_eq!(late.plan.mode, ArmMode::DefaultFade);
        assert_eq!((late.plan.start, late.plan.end), (180.0, 182.0));
        assert_eq!(late.mix_plan, None);
        assert_eq!(
            late.fallback_reason,
            Some(MixPlanFallbackReason::NoUsablePlan)
        );
        let warning = late.warning.expect("no-fit warning");
        assert!(warning.contains("phrase boundary"), "warning: {warning}");
        assert!(warning.contains("Default fade"), "warning: {warning}");

        let none = resolve_next(185.0, &context, Some(&outgoing), Some(&pair), None);
        assert_eq!(none.plan.mode, ArmMode::DefaultFade);
        assert_eq!((none.plan.start, none.plan.end), (185.0, 187.0));
        assert!(
            none.warning
                .expect("no-boundary warning")
                .contains("phrase boundary")
        );

        let empty = next_features(1_000_000, 192.0, &[]);
        let no_phrases = resolve_next(20.0, &context, Some(&empty), Some(&pair), None);
        assert_eq!(no_phrases.plan.mode, ArmMode::DefaultFade);
        assert_eq!((no_phrases.plan.start, no_phrases.plan.end), (20.0, 22.0));
        assert!(
            no_phrases
                .warning
                .expect("empty phrase warning")
                .contains("Default fade")
        );
    }

    #[test]
    fn next_missing_analysis_falls_back_to_immediate_default_fade_with_warning() {
        let mut context = analysed_context();
        context.incoming_analysed = false;
        let outgoing = next_features(1_000_000, 192.0, &[(0.0, "Intro"), (32.0, "Drop")]);
        let pair = phrase_plan(160.0, 192.0, 0.0);

        let resolved = resolve_next(20.0, &context, Some(&outgoing), Some(&pair), None);
        assert_eq!(resolved.plan.mode, ArmMode::DefaultFade);
        assert_eq!((resolved.plan.start, resolved.plan.end), (20.0, 22.0));
        assert_eq!(resolved.mix_plan, None);
        assert_eq!(
            resolved.fallback_reason,
            Some(MixPlanFallbackReason::MissingFeatures)
        );
        let warning = resolved.warning.expect("missing analysis warning");
        assert!(warning.contains("1000001"), "warning: {warning}");
        assert!(warning.contains("not been analysed"), "warning: {warning}");
        assert!(warning.contains("Default fade"), "warning: {warning}");
    }

    #[test]
    fn next_without_a_pair_plan_falls_back_with_warning() {
        let context = analysed_context();
        let outgoing = next_features(1_000_000, 192.0, &[(0.0, "Intro"), (32.0, "Drop")]);

        let resolved = resolve_next(
            20.0,
            &context,
            Some(&outgoing),
            None,
            Some("no phrase mix fits before the end of track 1000000"),
        );
        assert_eq!(resolved.plan.mode, ArmMode::DefaultFade);
        assert_eq!((resolved.plan.start, resolved.plan.end), (20.0, 22.0));
        assert_eq!(resolved.mix_plan, None);
        assert_eq!(
            resolved.fallback_reason,
            Some(MixPlanFallbackReason::NoUsablePlan)
        );
        let warning = resolved.warning.expect("unavailable plan warning");
        assert!(warning.contains("no phrase mix fits"), "warning: {warning}");
        assert!(warning.contains("Default fade"), "warning: {warning}");
    }

    #[test]
    fn driver_waits_until_the_outgoing_position_reaches_the_mix_point() {
        let plan = TransitionPlan {
            mode: ArmMode::PhrasePlan,
            start: 10.0,
            end: 20.0,
            swap: None,
            in_point: 2.0,
            beat_match: true,
        };
        let mut driver = TransitionDriver::new(Some(1), 2, plan);
        let before = driver.update(9.9, true, 0.01);
        assert!(!before.started);
        assert!(!before.finished);
        assert_eq!(driver.phase(), DriverPhase::Waiting);

        let at = driver.update(10.0, true, 0.01);
        assert!(at.started);
        assert!(!at.finished);
        assert!(at.emit_progress);
        assert_eq!(at.progress, 0.0);
        assert_eq!(driver.phase(), DriverPhase::Running);
        assert_eq!(driver.outgoing_track_id(), Some(1));
        assert_eq!(driver.incoming_track_id(), 2);
    }

    #[test]
    fn driver_waits_while_the_outgoing_deck_is_paused() {
        let plan = TransitionPlan {
            mode: ArmMode::DefaultFade,
            start: 10.0,
            end: 12.0,
            swap: None,
            in_point: 0.0,
            beat_match: false,
        };
        let mut driver = TransitionDriver::new(Some(1), 2, plan);
        let tick = driver.update(12.0, false, 0.1);
        assert!(!tick.started);
        assert_eq!(driver.phase(), DriverPhase::Waiting);
    }

    #[test]
    fn driver_progress_follows_the_outgoing_position_and_finishes_at_the_mix_end() {
        let plan = TransitionPlan {
            mode: ArmMode::PhrasePlan,
            start: 10.0,
            end: 20.0,
            swap: None,
            in_point: 0.0,
            beat_match: true,
        };
        let mut driver = TransitionDriver::new(Some(1), 2, plan);
        let start = driver.update(10.0, true, 0.0);
        assert!(start.started);
        assert_eq!(start.progress, 0.0);

        let halfway = driver.update(15.0, true, 0.05);
        assert_eq!(halfway.progress, 0.5);
        assert!(!halfway.emit_progress);
        assert!(!halfway.finished);

        let due = driver.update(16.0, true, 0.05);
        assert_eq!(due.progress, 0.6);
        assert!(due.emit_progress);

        let finished = driver.update(20.0, true, 0.01);
        assert_eq!(finished.progress, 1.0);
        assert!(finished.emit_progress);
        assert!(finished.finished);
        assert_eq!(driver.phase(), DriverPhase::Finished);

        let after = driver.update(21.0, true, 0.1);
        assert!(!after.started);
        assert!(!after.finished);
        assert_eq!(after.progress, 1.0);
    }

    #[test]
    fn driver_never_goes_backwards_and_finishes_when_the_outgoing_deck_stops() {
        let plan = TransitionPlan {
            mode: ArmMode::PhrasePlan,
            start: 10.0,
            end: 20.0,
            swap: None,
            in_point: 0.0,
            beat_match: true,
        };
        let mut driver = TransitionDriver::new(Some(1), 2, plan);
        driver.update(10.0, true, 0.0);
        let forward = driver.update(18.0, true, 0.0);
        assert_eq!(forward.progress, 0.8);
        let jumped_back = driver.update(14.0, true, 0.0);
        assert_eq!(jumped_back.progress, 0.8);
        let stopped = driver.update(14.0, false, 0.0);
        assert!(stopped.finished);
        assert_eq!(stopped.progress, 1.0);
    }

    #[test]
    fn driver_starts_late_with_progress_from_the_current_position() {
        let plan = TransitionPlan {
            mode: ArmMode::PhrasePlan,
            start: 10.0,
            end: 20.0,
            swap: None,
            in_point: 0.0,
            beat_match: true,
        };
        let mut driver = TransitionDriver::new(Some(1), 2, plan.clone());
        let late = driver.update(15.0, true, 0.0);
        assert!(late.started);
        assert_eq!(late.progress, 0.5);
        assert!(!late.finished);

        let mut past = TransitionDriver::new(Some(1), 2, plan);
        let done = past.update(21.0, true, 0.0);
        assert!(done.started);
        assert!(done.finished);
        assert_eq!(done.progress, 1.0);
    }

    #[test]
    fn driver_throttles_progress_events() {
        let plan = TransitionPlan {
            mode: ArmMode::PhrasePlan,
            start: 10.0,
            end: 20.0,
            swap: None,
            in_point: 0.0,
            beat_match: true,
        };
        let mut driver = TransitionDriver::new(Some(1), 2, plan);
        assert!(driver.update(10.0, true, 0.0).emit_progress);
        assert!(!driver.update(12.0, true, 0.04).emit_progress);
        assert!(!driver.update(13.0, true, 0.04).emit_progress);
        let due = driver.update(14.0, true, 0.04);
        assert!(due.emit_progress);
        assert_eq!(due.progress, 0.4);
        assert!(!driver.update(15.0, true, 0.04).emit_progress);
    }
}
