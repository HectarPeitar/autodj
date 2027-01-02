use autodj_engine_sidecar::pipeline;
use opendj_engine::{cache, scan};

mod common;
use common::*;

#[test]
fn engine_pipeline_matches_opendj_loader_and_warms_analysis_cache() {
    let temp = TempDir::new("pipeline-alignment");
    let root = temp.path();
    // Tests only: isolate openDJ's cache (and model directory) for deterministic
    // offline analysis; this test binary has no other test threads to race with.
    unsafe { std::env::set_var("OPENDJ_CACHE", root.join("cache")) };
    let engine_wav = root.join("engine.wav");
    let oracle_wav = root.join("oracle.wav");
    write_fixture_wav(&engine_wav, 8);
    write_fixture_wav(&oracle_wav, 8);
    let engine_track = scan::read_track(0, &engine_wav);
    let oracle_track = scan::read_track(0, &oracle_wav);

    let analysed = pipeline::analyse_track(&engine_track, false, |_| {}).expect("engine analysis");
    let oracle =
        opendj_engine::loader::analyse_file(&oracle_track, false).expect("openDJ analysis");

    assert_eq!(analysed.track.bpm, oracle.bpm);
    assert_eq!(analysed.track.first_beat, oracle.first_beat);
    assert_eq!(analysed.track.key, oracle.key);
    assert_eq!(analysed.track.duration, oracle.duration);
    assert_eq!(analysed.track.grid.to_text(), oracle.grid.to_text());
    assert_eq!(analysed.track.info.markers, oracle.info.markers);
    assert_eq!(analysed.features.bpm, analysed.track.bpm);
    assert_eq!(analysed.features.key, analysed.track.key);
    let expected_slices =
        (analysed.track.duration * pipeline::WAVEFORM_SUMMARY_RATE).ceil() as usize;
    assert_eq!(analysed.waveform.len(), expected_slices.max(1));
    let cached = cache::load(&engine_wav).expect("engine analysis warms openDJ's cache");
    assert_eq!(
        analysed.features.sound_start,
        pipeline::sound_start(&cached.waveform)
    );
    assert_eq!(
        analysed.features.sound_end,
        pipeline::sound_end(&cached.waveform, analysed.track.duration)
    );
}
