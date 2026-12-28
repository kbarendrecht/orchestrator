//! The record button's capture: the mic into `mic.wav` and system audio into
//! `system.wav`, each 16 kHz mono.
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
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SizedSample};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler};

/// What the speech model reads.
const RATE: u32 = 16_000;

/// How often a recording asks whether anything is playing.
const PLAYING_EVERY: Duration = Duration::from_secs(1);

/// The one recording, if any.
struct Active {
    stop: mpsc::Sender<()>,
    thread: JoinHandle<Result<()>>,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

/// Start recording the default input device into `dir/mic.wav`, and what the
/// Mac plays into `dir/system.wav`.
///
/// Returns once the mic is running, or with the reason it would not start (no
/// input device, a refused permission that CoreAudio reports as an error), so the
/// button never shows a recording that is not happening. **System audio is a
/// bonus, not a condition**: a Mac older than 14.2 or a tap that will not open
/// records the mic alone, and says so in the log.
pub fn start(dir: &Path) -> Result<()> {
    let mut active = ACTIVE.lock().unwrap_or_else(|p| p.into_inner());
    if active.is_some() {
        bail!("already recording");
    }
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let dir = dir.to_path_buf();
    let (stop_tx, stop_rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("voice-capture".into())
        .spawn(move || record(dir, stop_rx, ready_tx))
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

/// The recording thread: open the streams, write what they hear until told to stop.
fn record(dir: PathBuf, stop: mpsc::Receiver<()>, ready: mpsc::Sender<Result<()>>) -> Result<()> {
    let (mic_tx, mic_rx) = mpsc::sync_channel::<Vec<f32>>(256);
    let opened = open_mic(mic_tx)
        .and_then(|(stream, rate)| Ok((stream, WavSink::create(&dir.join("mic.wav"), rate)?)));
    let (mic_stream, mut mic) = match opened {
        Ok(s) => s,
        Err(e) => {
            let _ = ready.send(Err(e));
            return Ok(());
        }
    };
    let (sys_tx, sys_rx) = mpsc::sync_channel::<Vec<f32>>(256);
    let system = tap::Tap::open(sys_tx).and_then(|tap| {
        let sink = WavSink::create(&dir.join("system.wav"), tap.rate)?;
        Ok((tap, sink))
    });
    let (tap, mut sys) = match system {
        Ok((tap, sink)) => (Some(tap), Some(sink)),
        Err(e) => {
            tracing::warn!("recording the mic only, system audio would not open: {e:#}");
            (None, None)
        }
    };
    let _ = ready.send(Ok(()));
    let drain = |rx: &mpsc::Receiver<Vec<f32>>, sink: &mut WavSink| -> Result<()> {
        while let Ok(chunk) = rx.try_recv() {
            sink.push(&chunk)?;
        }
        Ok(())
    };
    let mut played = false;
    let mut asked: Option<Instant> = None;
    loop {
        if tap.is_some() && !played && asked.is_none_or(|t| t.elapsed() >= PLAYING_EVERY) {
            played = tap::others_playing();
            asked = Some(Instant::now());
        }
        drain(&mic_rx, &mut mic)?;
        if let Some(sys) = sys.as_mut() {
            drain(&sys_rx, sys)?;
        }
        if stop.recv_timeout(Duration::from_millis(50)).is_ok() {
            break;
        }
    }
    drop(mic_stream);
    drop(tap);
    drain(&mic_rx, &mut mic)?;
    mic.finish()?;
    if let Some(mut sys) = sys {
        drain(&sys_rx, &mut sys)?;
        let heard = sys.heard;
        sys.finish()?;
        // Zeros while nothing played are what a working tap records, so there is
        // no system channel to report on. Zeros while something played may be a
        // refused permission, and that file stays for the landing to say so.
        if !heard && !played {
            let path = dir.join("system.wav");
            std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
    }
    Ok(())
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
/// which the speech model hears as noise.
struct WavSink {
    wav: hound::WavWriter<std::io::BufWriter<std::fs::File>>,
    resampler: Option<Fft<f32>>,
    pending: Vec<f32>,
    out: Vec<f32>,
    /// Whether any sample was not zero.
    heard: bool,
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
            heard: false,
        })
    }

    fn push(&mut self, samples: &[f32]) -> Result<()> {
        self.heard |= samples.iter().any(|s| *s != 0.0);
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

/// What the Mac plays, through a Core Audio process tap.
///
/// A global mono tap of every process, in a private aggregate device of its own
/// so nothing the person sees in Sound settings changes. **A refused permission
/// is not an error here**: macOS hands the tap zeros, the same as when nothing
/// plays. [`tap::others_playing`] is what tells the two apart.
///
/// The workspace denies `unsafe_code`; this module opts in for one line, reading
/// the samples Core Audio hands the IO proc as a raw pointer and a byte count.
/// cidre has no safe view of an `AudioBuffer`'s data.
#[allow(unsafe_code)]
mod tap {
    use std::sync::mpsc;

    use anyhow::{bail, Context, Result};
    use cidre::core_audio::{aggregate_device_keys as agg, sub_device_keys as sub};
    use cidre::{cat, cf, core_audio as ca, ns, os};

    /// Process taps arrived in macOS 14.2. CoreAudio is weak-linked (`build.rs`),
    /// so on anything older the functions are null and must not be called.
    fn supported() -> bool {
        let v = objc2_foundation::NSProcessInfo::processInfo().operatingSystemVersion();
        (v.majorVersion, v.minorVersion) >= (14, 2)
    }

    /// Does another process have audio output running?
    ///
    /// Not this one: the tap's own aggregate device runs on the output device. A
    /// process may hold its output open while it plays nothing, so `true` is not
    /// proof of sound. A failed read is `false`, because a warning needs evidence.
    pub fn others_playing() -> bool {
        let me = i64::from(std::process::id());
        ca::System::processes().is_ok_and(|all| {
            all.iter().any(|p| {
                p.is_running_output().unwrap_or(false)
                    && p.pid().is_ok_and(|pid| i64::from(pid) != me)
            })
        })
    }

    /// Enough buffers for the output device's own input streams ahead of the tap's
    /// (a headset is both); only `number_buffers` of them are ever read.
    const MAX_BUFFERS: usize = 4;

    struct Ctx {
        tx: mpsc::SyncSender<Vec<f32>>,
    }

    /// Runs on Core Audio's IO thread: copy the tap's samples out and return.
    extern "C" fn io(
        _device: ca::Device,
        _now: &cat::AudioTimeStamp,
        input: &cat::AudioBufList<MAX_BUFFERS>,
        _input_time: &cat::AudioTimeStamp,
        _output: &mut cat::AudioBufList<1>,
        _output_time: &cat::AudioTimeStamp,
        ctx: Option<&mut Ctx>,
    ) -> os::Status {
        let Some(ctx) = ctx else {
            return os::Status::default();
        };
        let count = (input.number_buffers as usize).min(MAX_BUFFERS);
        // The tap's stream comes after the sub device's, so it is the last one.
        let Some(buf) = count
            .checked_sub(1)
            .and_then(|last| input.buffers.get(last))
        else {
            return os::Status::default();
        };
        if buf.data.is_null() || buf.number_channels != 1 {
            return os::Status::default();
        }
        let n = buf.data_bytes_size as usize / std::mem::size_of::<f32>();
        // SAFETY: Core Audio hands the IO proc `data_bytes_size` bytes of mono
        // f32 at `data` (the tap's format is checked as f32 mono in `open`), and
        // they stay valid until the proc returns; the slice is copied before that.
        let samples = unsafe { std::slice::from_raw_parts(buf.data.cast::<f32>(), n) };
        let _ = ctx.tx.try_send(samples.to_vec());
        os::Status::default()
    }

    /// A running tap. Dropping it stops the device, then destroys the aggregate
    /// device and the tap, in that order.
    pub struct Tap {
        pub rate: u32,
        started: Option<ca::hardware::StartedDevice<ca::AggregateDevice>>,
        _ctx: Box<Ctx>,
        _tap: ca::TapGuard,
    }

    impl Drop for Tap {
        fn drop(&mut self) {
            // Stop the IO proc before `_ctx` goes, which it points into.
            self.started.take();
        }
    }

    impl Tap {
        pub fn open(tx: mpsc::SyncSender<Vec<f32>>) -> Result<Self> {
            if !supported() {
                bail!("system audio needs macOS 14.2 or later");
            }
            let output = ca::System::default_output_device().context("no default output device")?;
            let output_uid = output.uid().context("the output device's uid")?;
            let desc = ca::TapDesc::with_mono_global_tap_excluding_processes(&ns::Array::new());
            let tap = desc
                .create_process_tap()
                .context("creating the process tap")?;
            let asbd = tap.asbd().context("the tap's format")?;
            if asbd.channels_per_frame != 1
                || asbd.bits_per_channel != 32
                || !asbd.format_flags.contains(cat::AudioFormatFlags::IS_FLOAT)
            {
                bail!("the tap is not mono f32: {asbd:?}");
            }
            let sub_device =
                cf::DictionaryOf::with_keys_values(&[sub::uid()], &[output_uid.as_type_ref()]);
            let tap_uid = tap.uid().context("the tap's uid")?;
            let sub_tap =
                cf::DictionaryOf::with_keys_values(&[sub::uid()], &[tap_uid.as_type_ref()]);
            let dict = cf::DictionaryOf::with_keys_values(
                &[
                    agg::is_private(),
                    agg::is_stacked(),
                    agg::tap_auto_start(),
                    agg::name(),
                    agg::main_sub_device(),
                    agg::uid(),
                    agg::sub_device_list(),
                    agg::tap_list(),
                ],
                &[
                    cf::Boolean::value_true().as_type_ref(),
                    cf::Boolean::value_false(),
                    cf::Boolean::value_true(),
                    cf::str!(c"Orchestrator voice"),
                    &output_uid,
                    &cf::Uuid::new().to_cf_string(),
                    &cf::ArrayOf::from_slice(&[sub_device.as_ref()]),
                    &cf::ArrayOf::from_slice(&[sub_tap.as_ref()]),
                ],
            );
            let device =
                ca::AggregateDevice::with_desc(&dict).context("creating the aggregate device")?;
            let mut ctx = Box::new(Ctx { tx });
            let proc_id = device
                .create_io_proc_id(io, Some(&mut *ctx))
                .context("registering the tap's IO proc")?;
            let started = ca::device_start(device, Some(proc_id)).context("starting the tap")?;
            Ok(Self {
                rate: asbd.sample_rate as u32,
                started: Some(started),
                _ctx: ctx,
                _tap: tap,
            })
        }
    }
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
