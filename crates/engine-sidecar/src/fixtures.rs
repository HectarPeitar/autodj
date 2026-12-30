//! Golden fixtures recorded from openDJ's ordering and phrase-aware mix plans.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use opendj_app_core::automix_phrases;
use opendj_engine::beats::BeatGrid;
use opendj_engine::key::{Key, Mixing};
use opendj_engine::mix_order::{self, Order};
use opendj_engine::track::{LibraryInfo, Marker, MarkerKind, Source, Track};
use serde::{Deserialize, Serialize};

pub const FORMAT_VERSION: u32 = 1;

pub const ORDER_NAMES: [&str; 6] = [
    "Shuffle",
    "BPM low to high",
    "BPM high to low",
    "Harmonic path",
    "Smooth flow",
    "Reverse",
];

/// Only content hashes for recorded audio and synthetic ids for deterministic fixtures.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureTrack {
    pub id: String,
    pub bpm: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub energy_rating: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default)]
    pub duration: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub first_beat: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound_start: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound_end: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<FixtureMarker>,
}

fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FixtureMarkerKind {
    Phrase,
    Automix,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureMarker {
    pub kind: FixtureMarkerKind,
    pub seconds: f64,
    pub name: String,
}

impl FixtureTrack {
    fn to_opendj_track(&self) -> Track {
        let markers = self
            .markers
            .iter()
            .map(|marker| Marker {
                kind: match marker.kind {
                    FixtureMarkerKind::Phrase => MarkerKind::Phrase,
                    FixtureMarkerKind::Automix => MarkerKind::Automix,
                },
                seconds: marker.seconds,
                end: None,
                name: marker.name.clone(),
                color: None,
                detected: marker.kind == FixtureMarkerKind::Phrase,
            })
            .collect();
        Track {
            id: 0,
            artist: String::new(),
            title: String::new(),
            album: String::new(),
            genre: String::new(),
            rating: 0,
            bpm: self.bpm,
            key: self.key.clone().unwrap_or_default(),
            duration: self.duration,
            first_beat: self.first_beat,
            grid: self
                .grid
                .as_deref()
                .map(BeatGrid::from_text)
                .unwrap_or_default(),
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

    fn sound_start(&self) -> f64 {
        self.sound_start.unwrap_or(0.0)
    }

    fn sound_end(&self) -> f64 {
        self.sound_end.unwrap_or(self.duration)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FixtureMixing {
    Harmonic,
    Fuzzy,
}

impl From<FixtureMixing> for Mixing {
    fn from(value: FixtureMixing) -> Self {
        match value {
            FixtureMixing::Harmonic => Mixing::Harmonic,
            FixtureMixing::Fuzzy => Mixing::Fuzzy,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderingFixture {
    pub format_version: u32,
    pub tracks: Vec<FixtureTrack>,
    pub cases: Vec<OrderingCase>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderingCase {
    pub name: String,
    pub fixed: usize,
    pub mixing: FixtureMixing,
    pub shuffle_seed: u64,
    pub orders: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnergyAwareFixture {
    pub format_version: u32,
    pub tracks: Vec<FixtureTrack>,
    pub cases: Vec<EnergyAwareCase>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnergyAwareCase {
    pub name: String,
    pub pool: Vec<String>,
    pub mixing: FixtureMixing,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planned_length_seconds: Option<f64>,
    pub energy_aware: Vec<String>,
    pub smooth_flow: Vec<String>,
}

pub fn write_fixture<T: Serialize>(path: &Path, fixture: &T) -> Result<(), String> {
    let mut text = serde_json::to_string_pretty(fixture).map_err(|e| e.to_string())?;
    text.push('\n');
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn load_ordering(path: &Path) -> Result<OrderingFixture, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let fixture: OrderingFixture =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if fixture.format_version != FORMAT_VERSION {
        return Err(format!(
            "{}: unsupported format version {}",
            path.display(),
            fixture.format_version
        ));
    }
    Ok(fixture)
}

pub fn load_energy_aware(path: &Path) -> Result<EnergyAwareFixture, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let fixture: EnergyAwareFixture =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if fixture.format_version != FORMAT_VERSION {
        return Err(format!(
            "{}: unsupported format version {}",
            path.display(),
            fixture.format_version
        ));
    }
    Ok(fixture)
}

fn parse_order(name: &str) -> Result<Order, String> {
    match name {
        "Shuffle" => Ok(Order::Shuffle),
        "BPM low to high" => Ok(Order::BpmUp),
        "BPM high to low" => Ok(Order::BpmDown),
        "Harmonic path" => Ok(Order::Harmonic),
        "Smooth flow" => Ok(Order::Flow),
        "Reverse" => Ok(Order::Reverse),
        other => Err(format!("unknown order {other:?}")),
    }
}

fn fixture_item(track: &FixtureTrack) -> Result<mix_order::Item, String> {
    let key = track
        .key
        .as_deref()
        .map(|text| Key::parse(text).ok_or_else(|| format!("{}: invalid key {text:?}", track.id)))
        .transpose()?;
    Ok(mix_order::Item {
        bpm: track.bpm,
        key,
    })
}

/// xorshift64* as openDJ's Automix order action drives `mix_order::order`.
fn xorshift64star(seed: u64) -> impl FnMut() -> u64 {
    let mut state = seed | 1;
    move || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlansFixture {
    pub format_version: u32,
    pub tracks: Vec<FixtureTrack>,
    pub cases: Vec<PlanCase>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanCase {
    pub name: String,
    pub out: String,
    pub inc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired: Option<FixturePaired>,
    pub in_point: f64,
    pub plan: Option<FixturePlan>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixturePaired {
    pub out_seconds: f64,
    pub in_seconds: f64,
    pub bars: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixturePlan {
    pub start: f64,
    pub end: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap: Option<f64>,
    pub from: FixtureStart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FixtureStart {
    Outro,
    Phrase,
    Imported,
    Paired,
}

impl From<automix_phrases::Start> for FixtureStart {
    fn from(start: automix_phrases::Start) -> Self {
        match start {
            automix_phrases::Start::Outro => FixtureStart::Outro,
            automix_phrases::Start::Phrase => FixtureStart::Phrase,
            automix_phrases::Start::Imported => FixtureStart::Imported,
            automix_phrases::Start::Paired => FixtureStart::Paired,
        }
    }
}

impl From<automix_phrases::Plan> for FixturePlan {
    fn from(plan: automix_phrases::Plan) -> Self {
        FixturePlan {
            start: plan.start,
            end: plan.end,
            swap: plan.swap,
            from: plan.from.into(),
        }
    }
}

pub fn load_plans(path: &Path) -> Result<PlansFixture, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let fixture: PlansFixture =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if fixture.format_version != FORMAT_VERSION {
        return Err(format!(
            "{}: unsupported format version {}",
            path.display(),
            fixture.format_version
        ));
    }
    Ok(fixture)
}

fn find_track<'a>(tracks: &'a [FixtureTrack], id: &str) -> Result<&'a FixtureTrack, String> {
    tracks
        .iter()
        .find(|track| track.id == id)
        .ok_or_else(|| format!("unknown track {id:?}"))
}

pub fn compute_plan(
    tracks: &[FixtureTrack],
    case: &PlanCase,
) -> Result<(f64, Option<FixturePlan>), String> {
    let out_fixture = find_track(tracks, &case.out)?;
    let inc_fixture = find_track(tracks, &case.inc)?;
    let out = out_fixture.to_opendj_track();
    let inc = inc_fixture.to_opendj_track();
    let out_phrases = automix_phrases::of(&out);
    let in_phrases = automix_phrases::of(&inc);
    let in_point = automix_phrases::in_point(&inc, &in_phrases, inc_fixture.sound_start());
    let paired = case.paired.map(|paired| automix_phrases::Paired {
        out_seconds: paired.out_seconds,
        in_seconds: paired.in_seconds,
        bars: paired.bars,
    });
    let cue = paired.map_or(in_point, |paired| paired.in_seconds);
    let plan = automix_phrases::plan(
        &out,
        &out_phrases,
        out_fixture.sound_end(),
        &inc,
        &in_phrases,
        cue,
        paired,
    );
    Ok((in_point, plan.map(FixturePlan::from)))
}

pub fn compute_order(
    tracks: &[FixtureTrack],
    fixed: usize,
    mixing: FixtureMixing,
    shuffle_seed: u64,
    order_name: &str,
) -> Result<Vec<String>, String> {
    let order = parse_order(order_name)?;
    let items = tracks
        .iter()
        .map(fixture_item)
        .collect::<Result<Vec<_>, _>>()?;
    let mut random = xorshift64star(shuffle_seed);
    let picked = mix_order::order(&items, fixed, order, mixing.into(), &mut random);
    Ok(picked.into_iter().map(|i| tracks[i].id.clone()).collect())
}
