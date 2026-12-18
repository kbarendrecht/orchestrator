//! The record button's capture: the mic into `mic.wav`, 16 kHz mono.
//!
//! **In the app's process**, because macOS grants the microphone to the process
//! that opens it; a capture in the daemon or in `orch` would prompt as something
//! nobody recognises. The host decides where the files go and what happens to
//! them after (`orchd_serve::voice`); this only records.
//!
//! The stream lives on a thread of its own and never leaves it: a cpal stream is
//! not `Send` on every platform, and the host calls start and stop from whatever
//! worker its request landed on.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SizedSample};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler};

/// What whisper reads.
const RATE: u32 = 16_000;

/// The one recording, if any.
struct Active {
    stop: mpsc::Sender<()>,
    thread: JoinHandle<Result<()>>,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

/// Start recording the default input device into `dir/mic.wav`.
///
/// Returns once the stream is running, or with the reason it would not start
/// (no input device, a refused permission that CoreAudio reports as an error),
/// so the button never shows a recording that is not happening.
pub fn start(dir: &Path) -> Result<()> {
    let mut active = ACTIVE.lock().unwrap_or_else(|p| p.into_inner());
    if active.is_some() {
        bail!("already recording");
    }
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = dir.join("mic.wav");
    let (stop_tx, stop_rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("voice-mic".into())
        .spawn(move || record(path, stop_rx, ready_tx))
        .context("starting the recording thread")?;
    match ready_rx.recv() {
        Ok(Ok(())) => {
            *active = Some(Active {
                stop: stop_tx,
                thread,
            });
            Ok(())
        }
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => match thread.join() {
            Ok(Err(e)) => Err(e),
            _ => Err(anyhow!("the recording thread ended before it started")),
        },
    }
}

/// Stop the recording and finish `mic.wav`. Blocking: it waits for the last
/// samples to be written and the header to be closed.
pub fn stop() -> Result<()> {
    let active = ACTIVE.lock().unwrap_or_else(|p| p.into_inner()).take();
    let Some(active) = active else {
        bail!("not recording");
    };
    let _ = active.stop.send(());
    active
        .thread
        .join()
        .map_err(|_| anyhow!("the recording thread panicked"))?
}

/// The recording thread: open the stream, write what it hears until told to stop.
fn record(path: PathBuf, stop: mpsc::Receiver<()>, ready: mpsc::Sender<Result<()>>) -> Result<()> {
    let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(256);
    let opened = open_mic(tx);
    let (stream, rate) = match opened {
        Ok(s) => s,
        Err(e) => {
            let _ = ready.send(Err(e));
            return Ok(());
        }
    };
    let mut sink = match WavSink::create(&path, rate) {
        Ok(s) => s,
        Err(e) => {
            let _ = ready.send(Err(e));
            return Ok(());
        }
    };
    let _ = ready.send(Ok(()));
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => sink.push(&chunk)?,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if stop.try_recv().is_ok() {
            break;
        }
    }
    drop(stream);
    while let Ok(chunk) = rx.try_recv() {
        sink.push(&chunk)?;
    }
    sink.finish()
}

/// Open the default input device. Each callback's frames go down `tx` as mono
/// f32 at the device's own rate.
fn open_mic(tx: mpsc::SyncSender<Vec<f32>>) -> Result<(cpal::Stream, u32)> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .context("no microphone: macOS reports no input device")?;
    let config = device
        .default_input_config()
        .context("reading the microphone's format")?;
    let rate = config.sample_rate();
    let channels = usize::from(config.channels()).max(1);
    let format = config.sample_format();
    let config: cpal::StreamConfig = config.into();
    let stream = match format {
        SampleFormat::F32 => build::<f32>(&device, &config, channels, tx),
        SampleFormat::I16 => build::<i16>(&device, &config, channels, tx),
        SampleFormat::I32 => build::<i32>(&device, &config, channels, tx),
        other => bail!("the microphone's sample format {other} is not one this reads"),
    }?;
    stream.play().context("starting the microphone")?;
    Ok((stream, rate))
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    tx: mpsc::SyncSender<Vec<f32>>,
) -> Result<cpal::Stream>
where
    T: SizedSample,
    f32: cpal::FromSample<T>,
{
    device
        .build_input_stream(
            *config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                let mono: Vec<f32> = data
                    .chunks(channels)
                    .map(|frame| {
                        frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / frame.len() as f32
                    })
                    .collect();
                // A full queue means the writer is stuck; dropping a chunk is
                // better than blocking CoreAudio's thread.
                let _ = tx.try_send(mono);
            },
            |e| tracing::warn!("the microphone stream reported: {e}"),
            None,
        )
        .context("opening the microphone")
}

/// A 16 kHz mono 16-bit WAV, fed mono f32 at the source's rate.
///
/// **One resampler for the whole stream**, not one per chunk: a fresh resampler
/// per callback starts from silence each time and clicks at every boundary,
/// which whisper hears as noise.
struct WavSink {
    wav: hound::WavWriter<std::io::BufWriter<std::fs::File>>,
    resampler: Option<Fft<f32>>,
    pending: Vec<f32>,
    out: Vec<f32>,
}

impl WavSink {
    fn create(path: &Path, rate: u32) -> Result<Self> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let wav = hound::WavWriter::create(path, spec)
            .with_context(|| format!("creating {}", path.display()))?;
        let resampler = if rate == RATE {
            None
        } else {
            Some(
                Fft::<f32>::new(rate as usize, RATE as usize, 1024, 1, FixedSync::Input)
                    .map_err(|e| anyhow!("building the resampler from {rate} Hz: {e}"))?,
            )
        };
        let out = vec![0.0; resampler.as_ref().map_or(0, |r| r.output_frames_max())];
        Ok(Self {
            wav,
            resampler,
            pending: Vec::new(),
            out,
        })
    }

    fn push(&mut self, samples: &[f32]) -> Result<()> {
        let Some(resampler) = self.resampler.as_mut() else {
            return write(&mut self.wav, samples);
        };
        self.pending.extend_from_slice(samples);
        loop {
            let need = resampler.input_frames_next();
            if self.pending.len() < need {
                return Ok(());
            }
            let chunk: Vec<f32> = self.pending.drain(..need).collect();
            let input = InterleavedSlice::new(&chunk, 1, need)
                .map_err(|e| anyhow!("resampler input: {e}"))?;
            let frames = self.out.len();
            let mut output = InterleavedSlice::new_mut(&mut self.out, 1, frames)
                .map_err(|e| anyhow!("resampler output: {e}"))?;
            let (_, written) = resampler
                .process_into_buffer(&input, &mut output, None)
                .map_err(|e| anyhow!("resampling: {e}"))?;
            write(&mut self.wav, self.out.get(..written).unwrap_or_default())?;
        }
    }

    /// Resample what is left, shorter than a chunk, and close the header.
    fn finish(mut self) -> Result<()> {
        if let Some(resampler) = self.resampler.as_mut() {
            if !self.pending.is_empty() {
                let left = self.pending.len();
                let need = resampler.input_frames_next();
                self.pending.resize(need.max(left), 0.0);
                let input = InterleavedSlice::new(&self.pending, 1, need)
                    .map_err(|e| anyhow!("resampler input: {e}"))?;
                let frames = self.out.len();
                let mut output = InterleavedSlice::new_mut(&mut self.out, 1, frames)
                    .map_err(|e| anyhow!("resampler output: {e}"))?;
                let indexing = Indexing::new().partial_len(left);
                let (_, written) = resampler
                    .process_into_buffer(&input, &mut output, Some(&indexing))
                    .map_err(|e| anyhow!("resampling: {e}"))?;
                write(&mut self.wav, self.out.get(..written).unwrap_or_default())?;
            }
        }
        self.wav.finalize().context("closing the recording")
    }
}

fn write(
    wav: &mut hound::WavWriter<std::io::BufWriter<std::fs::File>>,
    samples: &[f32],
) -> Result<()> {
    for s in samples {
        wav.write_sample((s.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second at 48 kHz comes out as about a second at 16 kHz, in chunks of the
    /// odd sizes a CoreAudio callback hands over.
    #[test]
    fn a_48k_stream_lands_as_16k_mono() {
        let dir = std::env::temp_dir().join(format!("orchd-voice-sink-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mic.wav");
        let mut sink = WavSink::create(&path, 48_000).unwrap();
        let tone: Vec<f32> = (0..48_000)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5)
            .collect();
        for chunk in tone.chunks(471) {
            sink.push(chunk).unwrap();
        }
        sink.finish().unwrap();
        let reader = hound::WavReader::open(&path).unwrap();
        assert_eq!(reader.spec().sample_rate, 16_000);
        assert_eq!(reader.spec().channels, 1);
        let frames = reader.len();
        assert!((15_000..=16_100).contains(&frames), "{frames} frames");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
