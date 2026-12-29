//! `orch transcribe <recording dir> [--models <dir>]`: the record button's
//! transcriber, run once per Stop by the app.
//!
//! **A one-shot child, not a worker the app keeps.** A Metal crash takes only
//! this process, the model's memory is back the moment it exits, and there is no
//! idle timer to write. The cost is loading the model per Stop, about a
//! tenth of a second warm, which a Stop can afford.
//!
//! Reads `mic.wav` and, when it is there, `system.wav` (16 kHz mono, what the app
//! writes), and prints a [`Transcript`] as JSON. Each channel is transcribed on
//! its own, so which side of a call spoke comes from the channel, and a second model
//! tells apart several people on one.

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
    use orchd_serve::voice::{Channel, Heard, Segment, Source, Word};
    use transcribe_cpp::{
        DiarizeOptions, DiarizeSession, Model, RunOptions, Session, TimestampKind, TranscriptStyle,
        VadOptions, VadSession,
    };

    /// The samples of one WAV the app wrote, as the model wants them: f32, 16 kHz mono.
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
        // The library and ggml print their load chatter to stderr, and the app
        // reads stderr as the reason when this fails. Routed nowhere instead.
        transcribe_cpp::disable_logging();
        let model =
            Model::load(models.join(voice::MODEL.name)).context("loading the speech model")?;
        let vad =
            Model::load(models.join(voice::VAD.name)).context("loading the voice detector")?;
        let diarizer =
            Model::load(models.join(voice::DIARIZER.name)).context("loading the speaker model")?;
        let mut session = model.session().context("starting the speech model")?;
        let mut vad = vad.vad_session().context("starting the voice detector")?;
        let mut diarizer = diarizer
            .diarize_session()
            .context("starting the speaker model")?;
        let mut channels: Vec<Channel> = Vec::new();
        for source in [Source::System, Source::Mic] {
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
            let mut words = run_models(&mut session, &mut vad, &samples)
                .with_context(|| format!("transcribing {}", source.file()))?;
            // On a call the mic is you, and it is left at that: without headphones it
            // hears the other side too, and you would become one of several numbers.
            // With nobody on the other side it is a room.
            let on_a_call = channels.iter().any(|c| !c.segments.is_empty());
            if !on_a_call && !words.is_empty() {
                voice::attribute(&mut words, &voices(&mut diarizer, &samples)?);
            }
            let segments: Vec<Segment> = voice::segments(&words);
            channels.push(Channel {
                source,
                segments,
                silent: false,
            });
        }
        if channels.is_empty() {
            bail!("no mic.wav or system.wav in {}", dir.display());
        }
        // The mic first, as it was before the other side had to be known for it.
        channels.reverse();
        Ok(Transcript { channels })
    }

    fn run_models(
        session: &mut Session,
        vad: &mut VadSession,
        samples: &[f32],
    ) -> Result<Vec<Word>> {
        let options = RunOptions {
            timestamps: TimestampKind::Word,
            // Without the "uh"s and false starts, which nobody wants in a prompt.
            transcript_style: TranscriptStyle::Clean,
            // No `language`: Dutch or English, whichever was spoken. Naming it scored
            // no better, on short clips either.
            ..RunOptions::default()
        };
        let speech: Vec<_> = vad
            .run(samples, &VadOptions::default())
            .context("finding the speech")?
            .segments
            .iter()
            .map(|s| sample(s.start_sample)..sample(s.end_sample))
            .collect();
        let mut words = Vec::new();
        for turn in voice::turns(&speech, samples.len()) {
            let offset = turn.start as u64 * 1000 / voice::RATE as u64;
            let ms = |t: i64| offset + u64::try_from(t).unwrap_or(0);
            let heard = session
                .run(samples.get(turn).unwrap_or_default(), &options)
                .context("running the speech model")?;
            words.extend(heard.words.into_iter().map(|w| Word {
                start_ms: ms(w.t0_ms),
                end_ms: ms(w.t1_ms),
                text: w.text,
                voice: None,
            }));
        }
        Ok(words)
    }

    /// Who spoke when on one channel. Given the whole of it and not the turns: a voice
    /// keeps its number only within one run.
    fn voices(diarizer: &mut DiarizeSession, samples: &[f32]) -> Result<Vec<Heard>> {
        let ms = |t: i64| u64::try_from(t).unwrap_or(0);
        Ok(diarizer
            .run(samples, &DiarizeOptions::default())
            .context("telling the speakers apart")?
            .into_iter()
            .filter_map(|s| {
                Some(Heard {
                    voice: u32::try_from(s.speaker_id).ok()?,
                    start_ms: ms(s.t0_ms),
                    end_ms: ms(s.t1_ms),
                })
            })
            .collect())
    }

    fn sample(n: i64) -> usize {
        usize::try_from(n).unwrap_or(0)
    }
}

#[cfg(not(target_os = "macos"))]
mod engine {
    use super::*;

    pub fn transcribe(_dir: &Path, _models: &Path) -> Result<Transcript> {
        bail!("voice is macOS only")
    }
}
