//! Regenerates the committed golden fixtures from deterministic synthetic
//! tracks and the local read-only test audio folder (never committed).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use autodj_engine_sidecar::fixtures::{
    FORMAT_VERSION, FixtureMarker, FixtureMarkerKind, FixtureMixing, FixturePaired, FixtureTrack,
    ORDER_NAMES, OrderingCase, OrderingFixture, PlanCase, PlansFixture, compute_order,
    compute_plan, write_fixture,
};
use opendj_engine::track::{MarkerKind, Waveform};
use opendj_engine::{BeatGrid, cache, loader, scan};
use sha2::{Digest, Sha256};

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn build_ordering_case(
    name: &str,
    tracks: &[FixtureTrack],
    fixed: usize,
    mixing: FixtureMixing,
    shuffle_seed: u64,
) -> OrderingCase {
    let mut orders = BTreeMap::new();
    for order_name in ORDER_NAMES {
        let picked = compute_order(tracks, fixed, mixing, shuffle_seed, order_name)
            .unwrap_or_else(|e| panic!("{name} {order_name}: {e}"));
        orders.insert(order_name.to_string(), picked);
    }
    OrderingCase {
        name: name.to_string(),
        fixed,
        mixing,
        shuffle_seed,
        orders,
    }
}

fn synthetic_ordering() -> OrderingFixture {
    let specs = [
        ("synthetic:a", 128.0, Some("8A")),
        ("synthetic:b", 124.0, Some("9A")),
        ("synthetic:c", 122.0, Some("7A")),
        ("synthetic:d", 130.0, Some("10B")),
        ("synthetic:e", 126.0, Some("8B")),
        ("synthetic:f", 0.0, Some("11A")),
        ("synthetic:g", 125.0, None),
        ("synthetic:h", 125.0, Some("1A")),
    ];
    let tracks: Vec<FixtureTrack> = specs
        .into_iter()
        .map(|(id, bpm, key)| FixtureTrack {
            id: id.to_string(),
            bpm,
            key: key.map(str::to_string),
            duration: 300.0,
            first_beat: 0.0,
            grid: None,
            sound_start: None,
            sound_end: None,
            markers: Vec::new(),
        })
        .collect();
    let cases = vec![
        build_ordering_case(
            "all-six-orders",
            &tracks,
            0,
            FixtureMixing::Harmonic,
            123_456_789,
        ),
        build_ordering_case(
            "fixed-prefix",
            &tracks,
            2,
            FixtureMixing::Fuzzy,
            987_654_321,
        ),
    ];
    OrderingFixture {
        format_version: FORMAT_VERSION,
        tracks,
        cases,
    }
}

fn phrase_marker(bar: f64, kind: &str) -> FixtureMarker {
    FixtureMarker {
        kind: FixtureMarkerKind::Phrase,
        seconds: bar * 2.0,
        name: kind.to_string(),
    }
}

fn automix_marker(seconds: f64, name: &str) -> FixtureMarker {
    FixtureMarker {
        kind: FixtureMarkerKind::Automix,
        seconds,
        name: name.to_string(),
    }
}

fn synthetic_plan_track(
    id: &str,
    bars: f64,
    phrases: &[(f64, &str)],
    extra_markers: &[FixtureMarker],
) -> FixtureTrack {
    let mut markers: Vec<FixtureMarker> = phrases
        .iter()
        .map(|&(bar, kind)| phrase_marker(bar, kind))
        .collect();
    markers.extend(extra_markers.iter().cloned());
    FixtureTrack {
        id: id.to_string(),
        bpm: 120.0,
        key: Some("8A".to_string()),
        duration: bars * 2.0,
        first_beat: 0.0,
        grid: None,
        sound_start: None,
        sound_end: None,
        markers,
    }
}

fn build_plan_case(
    name: &str,
    tracks: &[FixtureTrack],
    out: &str,
    inc: &str,
    paired: Option<FixturePaired>,
) -> PlanCase {
    let probe = PlanCase {
        name: name.to_string(),
        out: out.to_string(),
        inc: inc.to_string(),
        paired,
        in_point: 0.0,
        plan: None,
    };
    let (in_point, plan) = compute_plan(tracks, &probe).unwrap_or_else(|e| panic!("{name}: {e}"));
    PlanCase {
        in_point,
        plan,
        ..probe
    }
}

fn synthetic_plans() -> PlansFixture {
    let mut tracks = vec![
        synthetic_plan_track(
            "synthetic:out-outro",
            96.0,
            &[(0.0, "Intro"), (16.0, "Drop"), (80.0, "Outro")],
            &[],
        ),
        synthetic_plan_track(
            "synthetic:out-long-outro",
            96.0,
            &[(0.0, "Intro"), (16.0, "Drop"), (64.0, "Outro")],
            &[],
        ),
        synthetic_plan_track(
            "synthetic:out-phrase-only",
            96.0,
            &[(0.0, "Intro"), (16.0, "Drop"), (72.0, "Chorus")],
            &[],
        ),
        synthetic_plan_track(
            "synthetic:out-no-plan",
            96.0,
            &[(0.0, "Intro"), (92.0, "Outro")],
            &[],
        ),
        synthetic_plan_track(
            "synthetic:out-fade",
            96.0,
            &[(0.0, "Intro"), (16.0, "Drop"), (80.0, "Outro")],
            &[automix_marker(170.0, "fadeStart")],
        ),
        synthetic_plan_track(
            "synthetic:out-swap",
            96.0,
            &[(0.0, "Intro"), (64.0, "Outro"), (72.0, "Breakdown")],
            &[],
        ),
        synthetic_plan_track(
            "synthetic:inc-intro16",
            96.0,
            &[(0.0, "Intro"), (16.0, "Drop")],
            &[],
        ),
        synthetic_plan_track(
            "synthetic:inc-intro8",
            96.0,
            &[(0.0, "Intro"), (8.0, "Drop")],
            &[],
        ),
        synthetic_plan_track(
            "synthetic:inc-intro4",
            96.0,
            &[(0.0, "Intro"), (4.0, "Drop")],
            &[],
        ),
        synthetic_plan_track(
            "synthetic:inc-intro40",
            96.0,
            &[(0.0, "Intro"), (40.0, "Drop")],
            &[],
        ),
        synthetic_plan_track("synthetic:inc-no-phrases", 96.0, &[], &[]),
        synthetic_plan_track(
            "synthetic:inc-realstart",
            96.0,
            &[(0.0, "Intro"), (16.0, "Drop")],
            &[automix_marker(4.0, "realStart")],
        ),
        synthetic_plan_track(
            "synthetic:inc-pickup",
            96.0,
            &[(0.0, "Intro"), (16.0, "Drop")],
            &[],
        ),
        synthetic_plan_track(
            "synthetic:inc-barline",
            96.0,
            &[(0.0, "Intro"), (16.0, "Drop")],
            &[],
        ),
    ];
    for track in &mut tracks {
        match track.id.as_str() {
            "synthetic:inc-realstart" => track.sound_start = Some(0.3),
            "synthetic:inc-pickup" => {
                track.first_beat = 0.75;
                track.grid = Some(BeatGrid::constant(120.0, 0.75).starting_at(0.75).to_text());
                track.sound_start = Some(0.1);
            }
            "synthetic:inc-barline" => track.sound_start = Some(9.1),
            _ => {}
        }
    }
    let cases = vec![
        build_plan_case(
            "outro-into-intro-16-bars",
            &tracks,
            "synthetic:out-outro",
            "synthetic:inc-intro16",
            None,
        ),
        build_plan_case(
            "short-intro-8-bars",
            &tracks,
            "synthetic:out-outro",
            "synthetic:inc-intro8",
            None,
        ),
        build_plan_case(
            "short-intro-4-bars-still-8",
            &tracks,
            "synthetic:out-outro",
            "synthetic:inc-intro4",
            None,
        ),
        build_plan_case(
            "long-intro-capped-at-32-bars",
            &tracks,
            "synthetic:out-long-outro",
            "synthetic:inc-intro40",
            None,
        ),
        build_plan_case(
            "phrase-start-without-outro",
            &tracks,
            "synthetic:out-phrase-only",
            "synthetic:inc-no-phrases",
            None,
        ),
        build_plan_case(
            "no-fitting-phrase",
            &tracks,
            "synthetic:out-no-plan",
            "synthetic:inc-no-phrases",
            None,
        ),
        build_plan_case(
            "imported-fade-start-wins",
            &tracks,
            "synthetic:out-fade",
            "synthetic:inc-intro16",
            None,
        ),
        build_plan_case(
            "paired-saved-mix-wins",
            &tracks,
            "synthetic:out-fade",
            "synthetic:inc-intro16",
            Some(FixturePaired {
                out_seconds: 128.0,
                in_seconds: 32.0,
                bars: 12.0,
            }),
        ),
        build_plan_case(
            "bass-swap-on-mid-phrase-change",
            &tracks,
            "synthetic:out-swap",
            "synthetic:inc-intro16",
            None,
        ),
        build_plan_case(
            "incoming-real-start-point",
            &tracks,
            "synthetic:out-outro",
            "synthetic:inc-realstart",
            None,
        ),
        build_plan_case(
            "incoming-pickup-cues-on-bar-one",
            &tracks,
            "synthetic:out-outro",
            "synthetic:inc-pickup",
            None,
        ),
        build_plan_case(
            "incoming-cues-on-bar-line",
            &tracks,
            "synthetic:out-outro",
            "synthetic:inc-barline",
            None,
        ),
    ];
    PlansFixture {
        format_version: FORMAT_VERSION,
        tracks,
        cases,
    }
}

/// openDJ's Automix silence threshold in waveform slices (see app's automix.rs).
const SILENCE: u8 = 8;

fn sound_start(waveform: &Waveform) -> f64 {
    let Some(bins) = waveform.levels.first() else {
        return 0.0;
    };
    let rate = waveform.bins_per_second;
    if rate <= 0.0 {
        return 0.0;
    }
    match bins.iter().position(|b| b[3] >= SILENCE) {
        Some(i) => i as f64 / rate,
        None => 0.0,
    }
}

fn sound_end(waveform: &Waveform, duration: f64) -> f64 {
    let Some(bins) = waveform.levels.first() else {
        return duration;
    };
    let rate = waveform.bins_per_second;
    if rate <= 0.0 || (bins.len() as f64 / rate) < duration - 0.5 {
        return duration;
    }
    match bins.iter().rposition(|b| b[3] >= SILENCE) {
        Some(i) => ((i + 1) as f64 / rate).min(duration),
        None => duration,
    }
}

fn file_sha256(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let mut out = String::with_capacity(64);
    for byte in hasher.finalize() {
        write!(&mut out, "{byte:02x}").expect("write to String");
    }
    Ok(out)
}

fn record_track(index: usize, hash: &str, path: &Path) -> Result<FixtureTrack, String> {
    let base = scan::read_track(index, path);
    let analysed = loader::analyse_file(&base, true)?;
    let mut analysis =
        cache::load(path).ok_or_else(|| format!("{}: no cached analysis", path.display()))?;
    cache::restore_file_waveform_detail(&mut analysis, path)?;
    let start = sound_start(&analysis.waveform);
    let end = sound_end(&analysis.waveform, analysed.duration);
    let markers = analysed
        .info
        .markers
        .iter()
        .filter_map(|marker| match marker.kind {
            MarkerKind::Phrase => Some(FixtureMarker {
                kind: FixtureMarkerKind::Phrase,
                seconds: marker.seconds,
                name: marker.name.clone(),
            }),
            MarkerKind::Automix if matches!(marker.name.as_str(), "fadeStart" | "realStart") => {
                Some(FixtureMarker {
                    kind: FixtureMarkerKind::Automix,
                    seconds: marker.seconds,
                    name: marker.name.clone(),
                })
            }
            _ => None,
        })
        .collect();
    Ok(FixtureTrack {
        id: format!("sha256:{hash}"),
        bpm: analysed.bpm,
        key: (!analysed.key.is_empty()).then_some(analysed.key.clone()),
        duration: analysed.duration,
        first_beat: analysed.first_beat,
        grid: (!analysed.grid.is_empty()).then(|| analysed.grid.to_text()),
        sound_start: (start != 0.0).then_some(start),
        sound_end: (end != analysed.duration).then_some(end),
        markers,
    })
}

fn record_audio(audio_dir: &Path, limit: usize) -> Result<(), String> {
    let files = scan::find_audio_files(audio_dir);
    if files.is_empty() {
        return Err(format!("{}: no audio files", audio_dir.display()));
    }
    let mut hashed = Vec::with_capacity(files.len());
    for path in files {
        hashed.push((file_sha256(&path)?, path));
    }
    hashed.sort_by(|a, b| a.0.cmp(&b.0));
    let mut tracks = Vec::new();
    for (hash, path) in hashed {
        if tracks.len() >= limit {
            break;
        }
        eprintln!("analysing sha256:{hash}");
        match record_track(tracks.len(), &hash, &path) {
            Ok(track) => {
                println!("analysed {}", track.id);
                tracks.push(track);
            }
            Err(e) => eprintln!("skipped a track: {e}"),
        }
    }
    if tracks.is_empty() {
        return Err("no tracks could be analysed".to_string());
    }
    let ordering = OrderingFixture {
        format_version: FORMAT_VERSION,
        tracks: tracks.clone(),
        cases: vec![build_ordering_case(
            "all-six-orders",
            &tracks,
            0,
            FixtureMixing::Harmonic,
            246_813_579,
        )],
    };
    let mut with_plans = Vec::new();
    let mut without_plans = Vec::new();
    // Bring in varied outgoing tracks: pair each incoming track against every other outgoing one.
    for (i, inc) in tracks.iter().enumerate() {
        for (o, out) in tracks.iter().enumerate() {
            if o == i {
                continue;
            }
            let case = build_plan_case(
                &format!("pair-{o:02}-{i:02}"),
                &tracks,
                &out.id,
                &inc.id,
                None,
            );
            if case.plan.is_some() {
                if with_plans.len() < 10 {
                    with_plans.push(case);
                }
            } else if without_plans.len() < 2 {
                without_plans.push(case);
            }
        }
    }
    with_plans.extend(without_plans);
    let plans = PlansFixture {
        format_version: FORMAT_VERSION,
        tracks,
        cases: with_plans,
    };
    let out = fixture_dir();
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    write_fixture(&out.join("ordering_recorded.json"), &ordering)?;
    println!("wrote {}", out.join("ordering_recorded.json").display());
    write_fixture(&out.join("plans_recorded.json"), &plans)?;
    println!("wrote {}", out.join("plans_recorded.json").display());
    Ok(())
}

fn default_audio_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RAVEFORM_AUDIO_DIR") {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join("raveform/audio"))
}

fn main() -> Result<(), String> {
    let mut audio_dir = default_audio_dir();
    let mut limit = 8usize;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--audio-dir" => audio_dir = args.next().map(PathBuf::from),
            "--tracks" => {
                limit = args
                    .next()
                    .ok_or_else(|| "--tracks needs a number".to_string())?
                    .parse()
                    .map_err(|e| format!("--tracks: {e}"))?;
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    let out = fixture_dir();
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    write_fixture(&out.join("ordering_synthetic.json"), &synthetic_ordering())?;
    println!("wrote {}", out.join("ordering_synthetic.json").display());
    write_fixture(&out.join("plans_synthetic.json"), &synthetic_plans())?;
    println!("wrote {}", out.join("plans_synthetic.json").display());
    match audio_dir {
        Some(dir) if dir.is_dir() => record_audio(&dir, limit)?,
        Some(dir) => eprintln!(
            "audio folder not found, recorded fixtures unchanged: {}",
            dir.display()
        ),
        None => eprintln!("no audio folder configured, recorded fixtures unchanged"),
    }
    Ok(())
}
