//! `orch transcribe`, driven as the app drives it: a directory of WAVs in, JSON out.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Command;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("orchd-transcribe-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// No model, no transcript, and a sentence saying where it looked. Runs
/// everywhere: the model check comes before anything platform-specific.
#[test]
fn without_the_model_it_refuses_and_says_where_it_looked() {
    let dir = scratch("nomodel");
    let models = dir.join("models");
    let out = Command::new(env!("CARGO_BIN_EXE_orch"))
        .arg("transcribe")
        .arg(&dir)
        .arg("--models")
        .arg(&models)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("the voice model is not in") && err.contains("models"),
        "{err}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A real transcription, on a Mac with the model on disk. **Skipped unless
/// `ORCHD_VOICE_MODELS` names the models' directory**: the model is 1.6 GB, so CI
/// never has it. The speech is `say`'s, so the test needs no fixture in the repo.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn a_recording_comes_back_per_channel_with_a_silent_one_marked() {
    let Some(models) = std::env::var_os("ORCHD_VOICE_MODELS").map(PathBuf::from) else {
        eprintln!("skipped: set ORCHD_VOICE_MODELS to the voice model directory");
        return;
    };
    let dir = scratch("real");
    let said = Command::new("say")
        .args(["Please run the tests again.", "-o"])
        .arg(dir.join("mic.wav"))
        .arg("--data-format=LEI16@16000")
        .status()
        .unwrap();
    assert!(said.success());
    // A second of zeros, which is what a refused system-audio permission records.
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(dir.join("system.wav"), spec).unwrap();
    for _ in 0..16_000 {
        w.write_sample(0i16).unwrap();
    }
    w.finalize().unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_orch"))
        .arg("transcribe")
        .arg(&dir)
        .arg("--models")
        .arg(&models)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let t: orchd_serve::voice::Transcript = serde_json::from_slice(&out.stdout).unwrap();
    let [mic, system] = t.channels.as_slice() else {
        panic!("two channels expected: {t:?}");
    };
    let said: String = mic.segments.iter().map(|s| s.text.to_lowercase()).collect();
    assert!(said.contains("tests"), "{said}");
    assert!(system.silent && system.segments.is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}
