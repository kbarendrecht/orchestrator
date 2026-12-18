//! `orch transcribe <recording dir> [--models <dir>]`: the record button's
//! transcriber, run once per Stop by the app.
//!
//! **A one-shot child, not a worker the app keeps.** A Metal crash takes only
//! this process, the model's 2 GB are back the moment it exits, and there is no
//! idle timer to write. The cost is loading the model per Stop, about half a
//! second warm, which a Stop can afford.
//!
//! Reads `mic.wav` and, when it is there, `system.wav` (16 kHz mono, what the app
//! writes), and prints a [`Transcript`] as JSON. Each channel is transcribed on
//! its own, so who said what comes from which channel it was on.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use orchd_serve::voice::{self, Transcript};

pub fn run(rest: &[String]) -> ExitCode {
    match transcribe(rest) {
        Ok(t) => match serde_json::to_string(&t) {
            Ok(json) => {
                println!("{json}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("orch transcribe: {e}");
                ExitCode::FAILURE
            }
        },
        Err(e) => {
            eprintln!("orch transcribe: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn transcribe(rest: &[String]) -> Result<Transcript> {
    let mut dir: Option<PathBuf> = None;
    let mut models: Option<PathBuf> = None;
    let mut args = rest.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--models" => models = args.next().map(PathBuf::from),
            _ if dir.is_none() => dir = Some(PathBuf::from(a)),
            other => bail!("unexpected argument `{other}`"),
        }
    }
    let dir = dir.context("needs the recording's directory")?;
    let models = match models {
        Some(m) => m,
        None => voice::dir()?,
    };
    if !voice::ready_in(&models) {
        bail!("the voice model is not in {}", models.display());
    }
    engine::transcribe(&dir, &models)
}

#[cfg(target_os = "macos")]
mod engine {
    use super::*;
    use orchd_serve::voice::{Channel, Segment, Source};
    use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

    /// The samples of one WAV the app wrote, as whisper wants them: f32, 16 kHz mono.
    fn read_wav(path: &Path) -> Result<Vec<f32>> {
        let reader =
            hound::WavReader::open(path).with_context(|| format!("reading {}", path.display()))?;
        let spec = reader.spec();
        if spec.sample_rate != 16_000 || spec.channels != 1 {
            bail!(
                "{} is {} Hz, {} channel(s); 16 kHz mono expected",
                path.display(),
                spec.sample_rate,
                spec.channels
            );
        }
        let samples: Result<Vec<f32>, _> = match spec.sample_format {
            hound::SampleFormat::Float => reader.into_samples::<f32>().collect(),
            hound::SampleFormat::Int => reader
                .into_samples::<i16>()
                .map(|s| s.map(|v| f32::from(v) / 32768.0))
                .collect(),
        };
        samples.with_context(|| format!("decoding {}", path.display()))
    }

    pub fn transcribe(dir: &Path, models: &Path) -> Result<Transcript> {
        // whisper.cpp and ggml print their load chatter to stderr, and the app
        // reads stderr as the reason when this fails. Routed nowhere instead.
        whisper_rs::install_logging_hooks();
        let model = models.join(voice::WHISPER.name);
        let vad = models.join(voice::VAD.name);
        let ctx = WhisperContext::new_with_params(&model, WhisperContextParameters::default())
            .context("loading the speech model")?;
        let mut channels = Vec::new();
        for source in [Source::Mic, Source::System] {
            let path = dir.join(source.file());
            if !path.exists() {
                continue;
            }
            let samples = read_wav(&path)?;
            // Digital silence, not quiet: a refused permission records zeros.
            if samples.iter().all(|s| *s == 0.0) {
                channels.push(Channel {
                    source,
                    segments: Vec::new(),
                    silent: true,
                });
                continue;
            }
            let segments = run_whisper(&ctx, &vad, &samples)
                .with_context(|| format!("transcribing {}", source.file()))?;
            channels.push(Channel {
                source,
                segments,
                silent: false,
            });
        }
        if channels.is_empty() {
            bail!("no mic.wav or system.wav in {}", dir.display());
        }
        Ok(Transcript { channels })
    }

    fn run_whisper(ctx: &WhisperContext, vad: &Path, samples: &[f32]) -> Result<Vec<Segment>> {
        let mut state = ctx.create_state().context("creating a whisper state")?;
        // whisper-cli's own default, which is what the WER table was measured on.
        let mut params = FullParams::new(SamplingStrategy::BeamSearch {
            beam_size: 5,
            patience: -1.0,
        });
        // Dutch or English, whichever was spoken: detected, never translated.
        params.set_language(Some("auto"));
        params.set_translate(false);
        // Temperature 0 and no fallback: a retry at a higher temperature is where
        // a long recording picks up invented sentences.
        params.set_temperature(0.0);
        params.set_temperature_inc(0.0);
        // Each window on its own. Carrying the last window's text as the prompt
        // is how one misheard phrase repeats for minutes in a long meeting.
        params.set_no_context(true);
        params.set_suppress_blank(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
        params.set_n_threads(i32::try_from(threads).unwrap_or(4));
        params.set_vad_model_path(Some(&vad.to_string_lossy()));
        params.enable_vad(true);
        state.full(params, samples).context("running whisper")?;
        let mut segments = Vec::new();
        for seg in state.as_iter() {
            let text = seg
                .to_str_lossy()
                .context("a segment's text")?
                .trim()
                .to_string();
            if voice::is_filler(&text) {
                continue;
            }
            // Centiseconds, as whisper.cpp counts them.
            let ms = |cs: i64| u64::try_from(cs).unwrap_or(0) * 10;
            segments.push(Segment {
                start_ms: ms(seg.start_timestamp()),
                end_ms: ms(seg.end_timestamp()),
                text,
            });
        }
        Ok(segments)
    }
}

#[cfg(not(target_os = "macos"))]
mod engine {
    use super::*;

    pub fn transcribe(_dir: &Path, _models: &Path) -> Result<Transcript> {
        bail!("voice is macOS only")
    }
}
