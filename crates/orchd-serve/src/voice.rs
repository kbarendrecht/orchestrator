//! Local voice: a record button per session, transcribed on this Mac.
//!
//! **Opt-in, and macOS on Apple Silicon only.** Off by default: nothing is
//! downloaded, no mic is opened and no button is drawn until `host.json`'s
//! `voice` is on. Cohere Transcribe 2 on Metal is what makes a Stop affordable
//! (about 80x realtime on an M5 Pro); an Intel Mac or a Linux box would get a
//! button that takes longer than the meeting did.
//!
//! This module is the host's half: where the models live, fetching them, and the
//! one recording the app may have going. Capture is the desktop shell's
//! (`desktop/src/voice.rs`), because the mic grant is the app's; transcribing is
//! `orch transcribe`, a one-shot child, so a Metal crash takes only it and its memory
//! is back the moment it exits.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

/// Whether this build can have a record button at all.
pub fn supported() -> bool {
    cfg!(all(target_os = "macos", target_arch = "aarch64"))
}

/// One file the transcriber needs, pinned by hash.
///
/// **Pinned to a revision, not `main`**: a URL that follows a branch can hand a
/// later download different bytes than the hash below, and that fails as "the
/// download is corrupt" on a machine where nothing is.
#[derive(Debug, Clone, Copy)]
pub struct ModelFile {
    pub name: &'static str,
    url: &'static str,
    sha256: &'static str,
    pub size: u64,
}

/// The speech model: Cohere Transcribe 2, 2B, at Q8. Measured here on FLEURS Dutch
/// against Whisper large-v3-turbo, which it replaced: 3.6% WER against 5.8%, and a
/// ten-minute recording in 8 seconds against 23. Its 450M sibling scored 5.1%, and
/// no better than Whisper on Dutch with English terms in it.
pub const MODEL: ModelFile = ModelFile {
    name: "cohere-transcribe-2.0-Q8_0.gguf",
    url: "https://huggingface.co/handy-computer/cohere-transcribe-2.0-gguf/resolve/c5ee570b152bafdede71a08da15a10526d889209/cohere-transcribe-2.0-Q8_0.gguf",
    sha256: "5541edf296d1c2eac72aa299d653ad750dc1161c8986e1a3df560c3f1507d9ca",
    size: 2_352_361_856,
};

/// Silero VAD, which finds the [`turns`] the speech model is given.
pub const VAD: ModelFile = ModelFile {
    name: "ggml-silero-v5.1.2.bin",
    url: "https://huggingface.co/ggml-org/whisper-vad/resolve/9ffd54a1e1ee413ddf265af9913beaf518d1639b/ggml-silero-v5.1.2.bin",
    sha256: "29940d98d42b91fbd05ce489f3ecf7c72f0a42f027e4875919a28fb4c04ea2cf",
    size: 885_098,
};

/// Nemotron 3 Diarization at Q8, which tells up to eight voices on one channel apart.
/// It numbers them and does not know who they are. See [`attribute`].
pub const DIARIZER: ModelFile = ModelFile {
    name: "Nemotron-3-Diarization-Q8_0.gguf",
    url: "https://huggingface.co/handy-computer/Nemotron-3-Diarization-gguf/resolve/dfb4385f5adcd8a108821404b787dbf3835b4590/Nemotron-3-Diarization-Q8_0.gguf",
    sha256: "8bb6dbb3de10c94f2b413e83e0219f6a7c4a86e3a9be3074e2b46e17b9770028",
    size: 108_664_384,
};

pub const MODELS: [ModelFile; 3] = [MODEL, VAD, DIARIZER];

/// The model an earlier build downloaded, which this one cannot read. See
/// [`upgrade`].
const RETIRED: &str = "ggml-large-v3-turbo.bin";

/// `<config root>/voice/`: the models, and `recordings/` under it.
pub fn dir() -> Result<PathBuf> {
    Ok(orchd::config::Config::config_dir()?.join("voice"))
}

/// Under [`dir`]: where a long transcript is written.
const RECORDINGS: &str = "recordings";

/// Where a long transcript is written.
pub fn recordings_dir() -> Result<PathBuf> {
    Ok(dir()?.join(RECORDINGS))
}

fn partial(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".partial");
    PathBuf::from(name)
}

/// Does the file at `path` hash to `expected`? Streams it: the model is 2.4 GB.
pub fn sha256_matches(path: &Path, expected: &str) -> Result<bool> {
    let mut file =
        std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(buf.get(..n).unwrap_or_default());
    }
    let got: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(got == expected)
}

/// What the Voice tab shows about the models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelState {
    Absent,
    Downloading,
    Ready,
    Failed,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ModelStatus {
    pub state: ModelState,
    /// Bytes on disk, partial downloads included, against `total`.
    pub done: u64,
    pub total: u64,
    pub error: Option<String>,
}

/// The fetch in flight, if any, and how the last one ended.
#[derive(Default)]
struct Fetch {
    running: bool,
    /// Set to stop the fetch: the curl in flight is killed and no next file starts.
    cancel: Arc<AtomicBool>,
    curl: Arc<Mutex<Option<Child>>>,
    error: Option<String>,
}

static FETCH: Mutex<Option<Fetch>> = Mutex::new(None);

fn with_fetch<T>(f: impl FnOnce(&mut Fetch) -> T) -> T {
    let mut held = FETCH.lock().unwrap_or_else(|p| p.into_inner());
    f(held.get_or_insert_with(Fetch::default))
}

/// Every model is in place. Their size is what is checked here, not their hash:
/// the hash was checked before the rename, and rehashing 2.4 GB per poll is not a
/// status read.
pub fn ready_in(dir: &Path) -> bool {
    MODELS
        .iter()
        .all(|m| std::fs::metadata(dir.join(m.name)).is_ok_and(|meta| meta.len() == m.size))
}

/// The models' state, for the Voice tab and the record button. Blocking file IO.
pub fn status() -> ModelStatus {
    let total = MODELS.iter().map(|m| m.size).sum();
    let Ok(dir) = dir() else {
        return ModelStatus {
            state: ModelState::Failed,
            done: 0,
            total,
            error: Some("no config directory".into()),
        };
    };
    let done = MODELS
        .iter()
        .map(|m| {
            let path = dir.join(m.name);
            std::fs::metadata(&path)
                .or_else(|_| std::fs::metadata(partial(&path)))
                .map_or(0, |meta| meta.len())
        })
        .sum();
    let (running, error) = with_fetch(|f| (f.running, f.error.clone()));
    let state = if ready_in(&dir) {
        ModelState::Ready
    } else if running {
        ModelState::Downloading
    } else if error.is_some() {
        ModelState::Failed
    } else {
        ModelState::Absent
    };
    ModelStatus {
        state,
        done,
        total,
        error: if state == ModelState::Failed {
            error
        } else {
            None
        },
    }
}

/// An install that has an earlier build's models: fetch what this build adds if voice
/// is `on`, and drop the retired file. Called once at start.
///
/// **Only when an earlier build's file is there**, so "Remove model" stays removed with
/// the switch left on. The retired file goes after the new model is in place, which is
/// also what makes a download the app was quit in the middle of resume at the next start.
pub fn upgrade(on: bool) -> Result<()> {
    let dir = dir()?;
    if on && outdated(&dir) {
        return fetch();
    }
    if !on {
        remove_with_partial(&dir.join(RETIRED))?;
    }
    Ok(())
}

/// Does `dir` hold an earlier build's models: the retired one, or the speech model
/// without a file this build needs beside it?
fn outdated(dir: &Path) -> bool {
    let speech = std::fs::metadata(dir.join(MODEL.name)).is_ok_and(|m| m.len() == MODEL.size);
    dir.join(RETIRED).exists() || (speech && !ready_in(dir))
}

fn remove_with_partial(path: &Path) -> Result<()> {
    for p in [partial(path), path.to_path_buf()] {
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("removing {}", p.display())),
        }
    }
    Ok(())
}

/// Start fetching whatever model is missing, unless a fetch is already running.
/// Returns at once; [`status`] reports the progress.
pub fn fetch() -> Result<()> {
    let dir = dir()?;
    let (cancel, curl) = {
        let mut held = FETCH.lock().unwrap_or_else(|p| p.into_inner());
        let fetch = held.get_or_insert_with(Fetch::default);
        if fetch.running {
            return Ok(());
        }
        fetch.running = true;
        fetch.error = None;
        fetch.cancel = Arc::new(AtomicBool::new(false));
        (fetch.cancel.clone(), fetch.curl.clone())
    };
    std::thread::Builder::new()
        .name("voice-fetch".into())
        .spawn(move || {
            let result = fetch_all(&dir, &cancel, &curl);
            with_fetch(|f| {
                f.running = false;
                f.error = match result {
                    Err(e) if !cancel.load(Ordering::SeqCst) => {
                        tracing::warn!("fetching the voice model failed: {e:#}");
                        Some(format!("{e:#}"))
                    }
                    _ => None,
                };
            });
        })
        .context("starting the model download")?;
    Ok(())
}

fn fetch_all(dir: &Path, cancel: &AtomicBool, curl: &Mutex<Option<Child>>) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    for model in MODELS {
        if cancel.load(Ordering::SeqCst) {
            bail!("cancelled");
        }
        fetch_one(dir, model, cancel, curl)?;
    }
    remove_with_partial(&dir.join(RETIRED))
}

/// Fetch one file into `<name>.partial`, check its hash, then rename it in place.
///
/// **`curl -C -`**, so a download stopped halfway (the box unticked, the app
/// quit, the wifi gone) picks up where it was instead of starting the 2.4 GB over.
/// curl and not an HTTP client in the daemon: the host has none, and the daemon
/// already depends on curl being there for the PR pane.
fn fetch_one(
    dir: &Path,
    model: ModelFile,
    cancel: &AtomicBool,
    curl: &Mutex<Option<Child>>,
) -> Result<()> {
    let path = dir.join(model.name);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() == model.size) {
        return Ok(());
    }
    let part = partial(&path);
    // A partial at full size is a finished download whose rename did not happen.
    // Asking curl to resume it gets a 416 back, so it is not asked.
    let have = std::fs::metadata(&part).map_or(0, |m| m.len());
    if have < model.size {
        let child = Command::new("curl")
            .args(["-fsSL", "--retry", "3", "-C", "-", "-o"])
            .arg(&part)
            .arg(model.url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("starting curl")?;
        *curl.lock().unwrap_or_else(|p| p.into_inner()) = Some(child);
        let status = loop {
            if cancel.load(Ordering::SeqCst) {
                let child = curl.lock().unwrap_or_else(|p| p.into_inner()).take();
                if let Some(mut c) = child {
                    let _ = c.kill();
                    let _ = c.wait();
                }
                bail!("cancelled");
            }
            let mut held = curl.lock().unwrap_or_else(|p| p.into_inner());
            let Some(c) = held.as_mut() else {
                bail!("cancelled");
            };
            if let Some(status) = c.try_wait()? {
                let mut err = String::new();
                if let Some(mut stderr) = c.stderr.take() {
                    let _ = stderr.read_to_string(&mut err);
                }
                *held = None;
                break (status, err);
            }
            drop(held);
            std::thread::sleep(Duration::from_millis(250));
        };
        if !status.0.success() {
            bail!("downloading {}: {}", model.name, status.1.trim());
        }
    }
    if !sha256_matches(&part, model.sha256)? {
        // A partial that hashes wrong never becomes right by resuming it.
        let _ = std::fs::remove_file(&part);
        bail!(
            "{} did not match its pinned hash, so it was thrown away",
            model.name
        );
    }
    std::fs::rename(&part, &path).with_context(|| format!("moving {} into place", model.name))
}

/// Stop a fetch in flight. What it had is kept, so the next one resumes.
pub fn cancel() {
    let (cancel, curl) = with_fetch(|f| (f.cancel.clone(), f.curl.clone()));
    cancel.store(true, Ordering::SeqCst);
    let child = curl.lock().unwrap_or_else(|p| p.into_inner()).take();
    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// The "remove model" button: stop any fetch and delete the models, their
/// partials and an earlier build's. Recordings are left alone; they are yours, not the model's.
pub fn remove() -> Result<()> {
    cancel();
    let dir = dir()?;
    for name in MODELS.iter().map(|m| m.name).chain([RETIRED]) {
        remove_with_partial(&dir.join(name))?;
    }
    with_fetch(|f| f.error = None);
    Ok(())
}

// --- the one recording -----------------------------------------------------------

/// Where the app's one recording is. **One at a time, and it belongs to the
/// session it started in**: the transcript goes back to that session's prompt
/// whichever session is on screen when it is ready.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Recording {
    Idle,
    Recording {
        checkout: String,
        session: String,
        /// Milliseconds since the epoch, so the page counts the time itself.
        started_ms: u64,
        /// Where the capture writes its WAVs.
        #[serde(skip)]
        dir: PathBuf,
        /// Where the models are, for the transcriber.
        #[serde(skip)]
        models: PathBuf,
    },
    Transcribing {
        checkout: String,
        session: String,
        /// How long the recording was, for the pill's "Transcribing 24 min".
        seconds: u64,
    },
    /// Ready for the page to put into the session's prompt, after which it acks.
    Done {
        checkout: String,
        session: String,
        /// What goes into the prompt: the transcript, or a file's path.
        text: String,
    },
    Failed {
        checkout: String,
        session: String,
        error: String,
    },
}

static RECORDING: Mutex<Recording> = Mutex::new(Recording::Idle);

fn recording() -> std::sync::MutexGuard<'static, Recording> {
    RECORDING.lock().unwrap_or_else(|p| p.into_inner())
}

/// The recording's state, for the button.
pub fn current() -> Recording {
    recording().clone()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Begin a recording for `session` in `checkout`, transcribed later with the
/// models in `models`. `capture` starts the app's capture into the directory it
/// is given. Blocking.
///
/// A finished or failed recording nobody acked is replaced: starting a new one
/// is the answer to it.
pub fn begin(
    models: &Path,
    checkout: String,
    session: String,
    capture: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    if !ready_in(models) {
        bail!("the voice model is not downloaded yet");
    }
    let mut held = recording();
    match &*held {
        Recording::Recording { session: s, .. } | Recording::Transcribing { session: s, .. } => {
            bail!("already recording for another session ({s})")
        }
        _ => {}
    }
    let dir = models.join("capture").join(now_ms().to_string());
    capture(&dir)?;
    // After the capture is running: opening the mic takes a second or two, more
    // when macOS asks for it, and none of that is recording.
    let started_ms = now_ms();
    *held = Recording::Recording {
        checkout,
        session,
        started_ms,
        dir,
        models: models.to_path_buf(),
    };
    Ok(())
}

/// Stop the recording and transcribe it in the background. `stop` finishes the
/// app's capture. Blocking until the capture is closed; the transcription is not
/// waited for, [`current`] reports it.
pub fn end(stop: impl FnOnce() -> Result<()>, orch: Option<PathBuf>) -> Result<()> {
    let (checkout, session, started_ms, capture_dir, models) = match &*recording() {
        Recording::Recording {
            checkout,
            session,
            started_ms,
            dir,
            models,
        } => (
            checkout.clone(),
            session.clone(),
            *started_ms,
            dir.clone(),
            models.clone(),
        ),
        _ => bail!("not recording"),
    };
    let stopped = stop();
    let seconds = now_ms().saturating_sub(started_ms) / 1000;
    if let Err(e) = stopped {
        *recording() = Recording::Failed {
            checkout,
            session,
            error: format!("{e:#}"),
        };
        return Err(e);
    }
    *recording() = Recording::Transcribing {
        checkout: checkout.clone(),
        session: session.clone(),
        seconds,
    };
    std::thread::Builder::new()
        .name("voice-transcribe".into())
        .spawn(move || {
            let landed = orch
                .context("no `orch` beside the app to transcribe with")
                .and_then(|orch| transcribe(&orch, &capture_dir, &models))
                .and_then(|t| land(&t, started_ms, &models.join(RECORDINGS)));
            *recording() = match landed {
                Ok(landed) => {
                    // The audio goes once its transcript exists; only the text stays.
                    let _ = std::fs::remove_dir_all(&capture_dir);
                    Recording::Done {
                        checkout,
                        session,
                        text: landed,
                    }
                }
                Err(e) => {
                    tracing::warn!("transcribing a recording failed: {e:#}");
                    // Kept on a failure, so the audio is not lost with the error.
                    Recording::Failed {
                        checkout,
                        session,
                        error: format!("{e:#} (the audio is in {})", capture_dir.display()),
                    }
                }
            };
        })
        .context("starting the transcription")?;
    Ok(())
}

/// The page has the transcript in the prompt, or has shown the failure.
pub fn ack() {
    let mut held = recording();
    if matches!(&*held, Recording::Done { .. } | Recording::Failed { .. }) {
        *held = Recording::Idle;
    }
}

/// Run `orch transcribe` on a finished recording.
fn transcribe(orch: &Path, capture_dir: &Path, models: &Path) -> Result<Transcript> {
    let out = Command::new(orch)
        .arg("transcribe")
        .arg(capture_dir)
        .arg("--models")
        .arg(models)
        .stdin(Stdio::null())
        .output()
        .context("running orch transcribe")?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    serde_json::from_slice(&out.stdout).context("reading what orch transcribe printed")
}

/// Up to this many characters, a transcript of you alone is typed into the
/// prompt as it is. A sentence or a minute of talking fits; past it, the prompt
/// becomes a wall nobody edits, so the text goes to a file instead.
pub const PROMPT_LIMIT: usize = 1500;

/// What goes into the prompt for a transcript. Short and yours alone: the text itself. Long,
/// or with anybody else in it: a markdown file with a line per turn, named by [`Who`],
/// in `recordings`, and the prompt gets its quoted path.
///
/// **A system channel of only zeros is no news.** A refused permission records those, and
/// so does a Mac that plays nothing. Core Audio does not say which: an app can hold its
/// output open for hours without a sound.
pub fn land(t: &Transcript, started_ms: u64, recordings: &Path) -> Result<String> {
    let channel = |source| t.channels.iter().find(|c| c.source == source);
    if channel(Source::Mic).is_some_and(|c| c.silent) {
        bail!(
            "the microphone recorded only silence; macOS may have refused it \
             (System Settings › Privacy & Security › Microphone)"
        );
    }
    let system = channel(Source::System);
    let others_spoke = system.is_some_and(|c| !c.segments.is_empty());
    let lines = merge(&t.channels);
    if lines.is_empty() {
        bail!("no speech was heard in the recording");
    }
    let alone = !others_spoke && lines.iter().all(|l| l.who == Who::Me);
    if alone {
        let text = lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if text.chars().count() <= PROMPT_LIMIT {
            return Ok(text);
        }
    }
    let path = write_transcript(recordings, started_ms, &lines)?;
    Ok(format!("{} ", shell_quote(&path.to_string_lossy())))
}

/// Quoted the way the page quotes a dropped file's path, so a path with a space
/// in it (the macOS config dir has one) reaches the agent as one path.
fn shell_quote(p: &str) -> String {
    let plain = p
        .chars()
        .all(|c| c.is_alphanumeric() || "_@%+=:,./-".contains(c));
    if plain {
        p.to_string()
    } else {
        format!("'{}'", p.replace('\'', "'\\''"))
    }
}

/// `YYYY-MM-DD` and `HH:MM` for a time in milliseconds since the epoch, in UTC.
///
/// UTC because the workspace carries no date crate and the local zone needs one
/// or a libc call; the file says it is UTC. The date is Hinnant's
/// `civil_from_days`, the inverse of the one in `orchd_repo::reviews`.
fn utc(ms: u64) -> (String, String) {
    let secs = i64::try_from(ms / 1000).unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        format!("{year:04}-{month:02}-{day:02}"),
        format!("{:02}:{:02}", rem / 3600, rem % 3600 / 60),
    )
}

/// Write the transcript as markdown, one `[mm:ss] me: …` line per turn.
fn write_transcript(recordings: &Path, started_ms: u64, lines: &[Line]) -> Result<PathBuf> {
    std::fs::create_dir_all(recordings)
        .with_context(|| format!("creating {}", recordings.display()))?;
    let (date, time) = utc(started_ms);
    let mut body = format!("# Recording, {date} {time} UTC\n\n");
    for l in lines {
        let s = l.start_ms / 1000;
        let stamp = if s >= 3600 {
            format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
        } else {
            format!("{:02}:{:02}", s / 60, s % 60)
        };
        body.push_str(&format!("[{stamp}] {}: {}\n\n", l.who, l.text));
    }
    let stem = format!("{date}-{}", time.replace(':', ""));
    for n in 1..100 {
        let name = if n == 1 {
            format!("{stem}.md")
        } else {
            format!("{stem}-{n}.md")
        };
        let path = recordings.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut f) => {
                use std::io::Write;
                f.write_all(body.as_bytes())
                    .with_context(|| format!("writing {}", path.display()))?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("creating {}", path.display())),
        }
    }
    bail!(
        "no free name for the transcript in {}",
        recordings.display()
    )
}

// --- what `orch transcribe` prints ----------------------------------------------

/// Which side of a call a channel is. The mic is you; system audio is whoever
/// else the Mac is playing, which on a call is the other side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Mic,
    System,
}

impl Source {
    /// The file the app writes the channel to, in the recording's directory.
    pub fn file(self) -> &'static str {
        match self {
            Source::Mic => "mic.wav",
            Source::System => "system.wav",
        }
    }
}

/// One stretch of speech, in milliseconds from the start of the recording.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Segment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    /// Which voice on its channel said it, or `None` where one voice is all there is.
    pub voice: Option<u32>,
}

/// One channel's transcript.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Channel {
    pub source: Source,
    pub segments: Vec<Segment>,
    /// Every sample was zero. **Not the same as quiet**: a refused audio-capture
    /// permission records digital silence rather than failing. For the mic that is
    /// proof, and for system audio it is not ([`land`]).
    pub silent: bool,
}

/// What `orch transcribe` prints as JSON: one entry per channel it found.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Transcript {
    pub channels: Vec<Channel>,
}

/// Samples per second, in what the app writes and the models read.
pub const RATE: usize = 16_000;

/// A silence this long, in samples, ends a turn.
const TURN_GAP: usize = 5 * RATE;

/// Kept on both sides of a turn, so a soft first or last sound is not cut off.
const TURN_PAD: usize = RATE * 3 / 10;

/// The stretches of a recording worth transcribing, from where a VAD heard `speech`
/// in it, all in samples. `len` is the recording's.
///
/// **The model never sees a long silence.** One side of a call is mostly silence,
/// and given it whole the model times words inside the quiet before them, which puts
/// a line above the one it answers: 52 words in twelve simulated calls, against none
/// in turns. Pauses inside a turn stay, because cutting there loses context.
pub fn turns(speech: &[Range<usize>], len: usize) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for s in speech {
        match out.last_mut() {
            Some(last) if s.start.saturating_sub(last.end) < TURN_GAP => last.end = s.end,
            _ => out.push(s.clone()),
        }
    }
    for t in &mut out {
        t.start = t.start.saturating_sub(TURN_PAD);
        t.end = (t.end + TURN_PAD).min(len);
    }
    out
}

/// One word as the model timed it, in milliseconds from the start of the recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    /// Set by [`attribute`].
    pub voice: Option<u32>,
}

/// A stretch in which the diarizer heard one voice. Two voices can overlap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    pub voice: u32,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// A voice heard for less than this in a whole recording is not a person.
///
/// A cough or a door gets a number of its own, and one is enough to turn a short
/// dictation into a file with two speakers in it.
const VOICE_MIN_MS: u64 = 2000;

/// Give each word the voice that was speaking during it.
///
/// Nothing is set where only one voice is left after [`VOICE_MIN_MS`]: the channel
/// already says who that is. A word in no voice's stretch goes to the nearest one, as
/// the two models do not agree on where a word ends.
pub fn attribute(words: &mut [Word], heard: &[Heard]) {
    let mut spoke: BTreeMap<u32, u64> = BTreeMap::new();
    for h in heard {
        *spoke.entry(h.voice).or_default() += h.end_ms.saturating_sub(h.start_ms);
    }
    spoke.retain(|_, ms| *ms >= VOICE_MIN_MS);
    if spoke.len() < 2 {
        return;
    }
    let mut last = None;
    for w in words.iter_mut() {
        w.voice = heard
            .iter()
            .filter(|h| spoke.contains_key(&h.voice))
            .max_by_key(|h| {
                let overlap = w
                    .end_ms
                    .min(h.end_ms)
                    .saturating_sub(w.start_ms.max(h.start_ms));
                let away = h
                    .start_ms
                    .saturating_sub(w.end_ms)
                    .max(w.start_ms.saturating_sub(h.end_ms));
                // Two voices over the whole of a word: whoever was already talking.
                (overlap, Reverse(away), Some(h.voice) == last)
            })
            .map(|h| h.voice);
        last = w.voice;
    }
    rejoin(words);
}

/// This few words or fewer, short of a sentence's end, are the start of what follows.
const LEAD_IN: usize = 2;

/// Give the first words of a sentence to the voice that says the rest of it.
///
/// The two models disagree by a fraction of a second on where a turn starts, which
/// leaves "I" at the end of one line and "think so." on the next. Only a fragment this
/// short, and never across a pause: speech without punctuation has no other sign that
/// somebody else began.
///
/// Measured on five minutes each of two AMI meetings, a microphone on the table and
/// four people: 97.9% and 95.4% of words with the right speaker, from 97.0% and 94.7%.
fn rejoin(words: &mut [Word]) {
    let mut next: Option<(u64, Option<u32>)> = None;
    let mut end = words.len();
    while end > 0 {
        let mut start = end - 1;
        while start > 0 && same_breath(words.get(start - 1), words.get(start)) {
            start -= 1;
        }
        let Some(fragment) = words.get_mut(start..end) else {
            return;
        };
        if let (Some(tail), Some((at, voice))) = (fragment.last(), next) {
            if fragment.len() <= LEAD_IN
                && !ends_sentence(&tail.text)
                && at.saturating_sub(tail.end_ms) < PAUSE_MS
            {
                for w in fragment.iter_mut() {
                    w.voice = voice;
                }
            }
        }
        next = fragment.first().map(|w| (w.start_ms, w.voice));
        end = start;
    }
}

fn ends_sentence(text: &str) -> bool {
    text.trim_end().ends_with(['.', '?', '!'])
}

/// Does `b` go on where `a` was: the same voice, the same sentence, no pause?
fn same_breath(a: Option<&Word>, b: Option<&Word>) -> bool {
    a.zip(b).is_some_and(|(a, b)| {
        a.voice == b.voice
            && !ends_sentence(&a.text)
            && b.start_ms.saturating_sub(a.end_ms) < PAUSE_MS
    })
}

/// A silence this long between two words ends a segment.
const PAUSE_MS: u64 = 1000;

/// Cut timed words into segments: after a sentence, at a pause, and where the voice
/// changes.
///
/// The model's own segments are its 35-second windows, and [`merge`] orders by
/// where a segment starts, so an answer given inside one would land after the
/// whole of it. Not per word either: a "ja" over somebody's sentence would split it.
pub fn segments(words: &[Word]) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    for word in words {
        let text = word.text.trim();
        match out.last_mut() {
            Some(last)
                if !last.text.ends_with(['.', '?', '!'])
                    && last.voice == word.voice
                    && word.start_ms.saturating_sub(last.end_ms) < PAUSE_MS =>
            {
                last.text.push(' ');
                last.text.push_str(text);
                last.end_ms = word.end_ms;
            }
            _ => out.push(Segment {
                start_ms: word.start_ms,
                end_ms: word.end_ms,
                text: text.to_string(),
                voice: word.voice,
            }),
        }
    }
    out
}

/// Who a line is, in a transcript file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// The only voice on the mic.
    Me,
    /// The only voice in system audio.
    Others,
    /// One of several on a channel, numbered from 1 by who spoke first.
    Speaker(usize),
}

impl std::fmt::Display for Who {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Who::Me => f.write_str("me"),
            Who::Others => f.write_str("others"),
            Who::Speaker(n) => write!(f, "speaker {n}"),
        }
    }
}

/// One line of a transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub who: Who,
    pub start_ms: u64,
    pub text: String,
}

/// Merge the channels into lines in time order, one speaker per line.
///
/// Segments are ordered by when they start, a tie going to the mic. Consecutive
/// segments of the same speaker join into one line, so a long turn reads as a
/// paragraph rather than one line per sentence.
pub fn merge(channels: &[Channel]) -> Vec<Line> {
    let mut all: Vec<(Source, &Segment)> = channels
        .iter()
        .flat_map(|c| c.segments.iter().map(move |s| (c.source, s)))
        .collect();
    all.sort_by_key(|(source, s)| (s.start_ms, *source == Source::System));
    let mut voices: Vec<(Source, u32)> = Vec::new();
    let mut lines: Vec<Line> = Vec::new();
    for (source, seg) in all {
        let text = seg.text.trim();
        if text.is_empty() {
            continue;
        }
        let who = match (source, seg.voice) {
            (Source::Mic, None) => Who::Me,
            (Source::System, None) => Who::Others,
            (_, Some(v)) => {
                let known = voices.iter().position(|k| *k == (source, v));
                Who::Speaker(
                    1 + known.unwrap_or_else(|| {
                        voices.push((source, v));
                        voices.len() - 1
                    }),
                )
            }
        };
        match lines.last_mut() {
            Some(last) if last.who == who => {
                last.text.push(' ');
                last.text.push_str(text);
            }
            _ => lines.push(Line {
                who,
                start_ms: seg.start_ms,
                text: text.to_string(),
            }),
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_matches_its_own_hash_and_not_another() {
        let dir = std::env::temp_dir().join(format!("orchd-voice-sha-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("f");
        std::fs::write(&path, b"abc").unwrap();
        // sha256("abc"), the FIPS 180-2 test vector.
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(sha256_matches(&path, abc).unwrap());
        assert!(!sha256_matches(&path, MODEL.sha256).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ready_needs_every_model_at_its_size() {
        let dir = std::env::temp_dir().join(format!("orchd-voice-ready-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!ready_in(&dir));
        std::fs::write(dir.join(VAD.name), vec![0u8; VAD.size as usize]).unwrap();
        assert!(!ready_in(&dir), "the speech model is still missing");
        std::fs::write(dir.join(MODEL.name), b"short").unwrap();
        assert!(!ready_in(&dir), "a truncated model is not ready");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn seg(start_ms: u64, text: &str) -> Segment {
        Segment {
            start_ms,
            end_ms: start_ms + 1000,
            text: text.to_string(),
            voice: None,
        }
    }

    fn channel(source: Source, segments: Vec<Segment>) -> Channel {
        Channel {
            source,
            segments,
            silent: false,
        }
    }

    fn sparse_models(dir: &Path) {
        for m in MODELS {
            std::fs::File::create(dir.join(m.name))
                .unwrap()
                .set_len(m.size)
                .unwrap();
        }
    }

    fn word(start_ms: u64, end_ms: u64, text: &str) -> Word {
        Word {
            start_ms,
            end_ms,
            text: text.to_string(),
            voice: None,
        }
    }

    #[test]
    fn words_are_cut_after_a_sentence_and_at_a_pause() {
        let got = segments(&[
            word(0, 200, "Hoor"),
            word(250, 400, "je"),
            word(450, 600, "me?"),
            word(650, 900, "Ik"),
            word(1899, 2000, "wil"),
            word(3000, 3200, "mergen"),
        ]);
        let got: Vec<(u64, u64, &str)> = got
            .iter()
            .map(|s| (s.start_ms, s.end_ms, s.text.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                (0, 600, "Hoor je me?"),
                (650, 2000, "Ik wil"),
                (3000, 3200, "mergen"),
            ]
        );
        assert!(segments(&[]).is_empty());
    }

    fn heard(voice: u32, start_ms: u64, end_ms: u64) -> Heard {
        Heard {
            voice,
            start_ms,
            end_ms,
        }
    }

    #[test]
    fn words_go_to_the_voice_speaking_and_cut_where_it_changes() {
        let mut words = vec![
            word(0, 400, "Zullen"),
            word(500, 900, "we"),
            // In nobody's stretch, and nearer to the second voice.
            word(2900, 2950, "ja"),
            word(3000, 3400, "graag"),
            // Both voices over all of it: the one already talking keeps it.
            word(4000, 4200, "morgen"),
        ];
        attribute(
            &mut words,
            &[
                heard(0, 0, 2500),
                heard(3, 3000, 6000),
                heard(0, 3900, 4300),
            ],
        );
        let got: Vec<(Option<u32>, String)> = segments(&words)
            .into_iter()
            .map(|s| (s.voice, s.text))
            .collect();
        assert_eq!(
            got,
            vec![
                (Some(0), "Zullen we".into()),
                (Some(3), "ja graag morgen".into()),
            ]
        );
    }

    #[test]
    fn the_first_word_of_a_turn_joins_the_rest_of_its_sentence() {
        let mut words = vec![
            word(0, 900, "Refer"),
            word(1000, 1900, "later."),
            // Timed inside the first voice's stretch, said by the second.
            word(2000, 2100, "I"),
            word(2300, 2600, "think"),
            word(2700, 2900, "so."),
            // A whole short answer stays with who gave it.
            word(4000, 4200, "Yes."),
            word(4300, 4500, "Good."),
        ];
        attribute(
            &mut words,
            &[
                heard(0, 0, 2200),
                heard(1, 2200, 4200),
                heard(0, 4250, 4600),
            ],
        );
        let got: Vec<_> = words.iter().filter_map(|w| w.voice).collect();
        assert_eq!(got, vec![0, 0, 1, 1, 1, 1, 0]);
    }

    #[test]
    fn a_cough_is_not_a_second_speaker() {
        let mut words = vec![word(0, 400, "Draai"), word(5000, 5400, "tests")];
        attribute(&mut words, &[heard(0, 0, 4900), heard(1, 5000, 5400)]);
        assert!(words.iter().all(|w| w.voice.is_none()), "{words:?}");
    }

    #[test]
    fn a_room_on_the_mic_is_a_file_with_numbered_speakers_however_short() {
        let dir = scratch("room");
        let said = |voice, start_ms, text| Segment {
            voice: Some(voice),
            ..seg(start_ms, text)
        };
        let t = transcript(
            vec![
                said(2, 0, "Klaar?"),
                said(0, 2000, "Ja."),
                said(2, 4000, "Mooi."),
            ],
            None,
        );
        let landed = land(&t, 0, &dir).unwrap();
        let body = std::fs::read_to_string(landed.trim()).unwrap();
        assert!(
            body.contains(
                "[00:00] speaker 1: Klaar?\n\n[00:02] speaker 2: Ja.\n\n[00:04] speaker 1: Mooi."
            ),
            "{body}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An install from before a model was added gets it, and one whose models were
    /// removed does not get them back.
    #[test]
    fn a_model_added_since_is_fetched_and_a_removed_one_is_not() {
        let dir = scratch("outdated");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!outdated(&dir));
        sparse_models(&dir);
        assert!(!outdated(&dir));
        std::fs::remove_file(dir.join(DIARIZER.name)).unwrap();
        assert!(outdated(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_turn_ends_at_a_long_silence_and_is_padded_inside_the_recording() {
        let s = RATE;
        // A short pause stays in the turn, five seconds ends it, and the padding
        // stops at both ends of the recording.
        let got = turns(&[0..s, 3 * s..4 * s, 9 * s..10 * s], 10 * s);
        assert_eq!(got, vec![0..4 * s + TURN_PAD, 9 * s - TURN_PAD..10 * s]);
        assert!(turns(&[], 10 * s).is_empty());
    }

    /// The marker for an upgrade is the old file, so it may not stay behind once the
    /// new model is there, and other files are not ours to take.
    #[test]
    fn a_fetched_model_retires_the_old_one() {
        let dir = scratch("retire");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(RETIRED), b"old").unwrap();
        std::fs::write(partial(&dir.join(RETIRED)), b"old").unwrap();
        std::fs::write(dir.join("mine.md"), b"kept").unwrap();
        // Sparse, and at full size, so there is nothing to download.
        sparse_models(&dir);
        fetch_all(&dir, &AtomicBool::new(false), &Mutex::new(None)).unwrap();
        let mut left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, vec![DIARIZER.name, MODEL.name, VAD.name, "mine.md"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_channels_merge_in_time_order_one_speaker_per_line() {
        let mic = channel(
            Source::Mic,
            vec![seg(0, "Hoi."), seg(1500, "Hoor je me?"), seg(9000, "Mooi.")],
        );
        let system = channel(
            Source::System,
            vec![seg(4000, "Ja, prima."), seg(6000, " Ga je gang. ")],
        );
        let lines = merge(&[system, mic]);
        let got: Vec<(String, u64, &str)> = lines
            .iter()
            .map(|l| (l.who.to_string(), l.start_ms, l.text.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("me".into(), 0, "Hoi. Hoor je me?"),
                ("others".into(), 4000, "Ja, prima. Ga je gang."),
                ("me".into(), 9000, "Mooi."),
            ]
        );
    }

    #[test]
    fn a_tie_goes_to_the_mic_and_empty_segments_vanish() {
        let mic = channel(Source::Mic, vec![seg(100, "first")]);
        let system = channel(Source::System, vec![seg(100, "second"), seg(200, "   ")]);
        let lines = merge(&[system, mic]);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].who, Who::Me);
        assert_eq!(lines[1].text, "second");
    }

    /// One recording at a time, owned by its session; a failed transcription
    /// keeps the audio and says where; the ack clears it.
    #[test]
    fn a_recording_goes_from_start_to_ack() {
        let models = std::env::temp_dir().join(format!("orchd-voice-rec-{}", std::process::id()));
        std::fs::create_dir_all(&models).unwrap();
        // Sparse: only the size is read before the transcriber runs.
        sparse_models(&models);
        let mut captured = None;
        begin(&models, "/repo".into(), "s1".into(), |d| {
            captured = Some(d.to_path_buf());
            std::fs::create_dir_all(d)?;
            Ok(())
        })
        .unwrap();
        assert!(matches!(current(), Recording::Recording { ref session, .. } if session == "s1"));
        let again = begin(&models, "/repo".into(), "s2".into(), |_| Ok(()));
        assert!(again.unwrap_err().to_string().contains("already recording"));

        end(|| Ok(()), None).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let (error, session) = loop {
            if let Recording::Failed { error, session, .. } = current() {
                break (error, session);
            }
            assert!(std::time::Instant::now() < deadline, "{:?}", current());
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(session, "s1");
        assert!(error.contains("no `orch`"), "{error}");
        assert!(captured.unwrap().exists(), "the audio is kept on a failure");
        ack();
        assert_eq!(current(), Recording::Idle);
        std::fs::remove_dir_all(&models).unwrap();
    }

    fn transcript(mic: Vec<Segment>, system: Option<Channel>) -> Transcript {
        let mut channels = vec![channel(Source::Mic, mic)];
        channels.extend(system);
        Transcript { channels }
    }

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("orchd-voice-{name}-{}", std::process::id()))
    }

    #[test]
    fn a_short_dictation_is_the_prompt_itself() {
        let dir = scratch("short");
        let t = transcript(vec![seg(0, "Draai de tests"), seg(2000, "opnieuw.")], None);
        let landed = land(&t, 0, &dir).unwrap();
        assert_eq!(landed, "Draai de tests opnieuw.");
        assert!(!dir.exists(), "no file for a short one");
    }

    #[test]
    fn a_long_dictation_becomes_a_file_and_the_prompt_its_path() {
        let dir = scratch("long");
        let words = "word ".repeat(PROMPT_LIMIT / 5 + 10);
        let t = transcript(vec![seg(0, &words)], None);
        let landed = land(&t, 1_797_602_487_328, &dir).unwrap();
        let path = landed.trim();
        assert!(path.ends_with("2026-12-18-1401.md"), "{path}");
        let body = std::fs::read_to_string(path).unwrap();
        assert!(
            body.starts_with("# Recording, 2026-12-18 14:01 UTC"),
            "{body}"
        );
        assert!(body.contains("[00:00] me: word word"));
        // A second one in the same minute does not overwrite the first.
        let again = land(&t, 1_797_602_487_328, &dir).unwrap();
        assert!(again.trim().ends_with("2026-12-18-1401-2.md"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_call_is_a_file_of_me_and_others_however_short() {
        let dir = scratch("call");
        let others = channel(Source::System, vec![seg(65_000, "Klinkt goed.")]);
        let t = transcript(vec![seg(61_000, "Zullen we mergen?")], Some(others));
        let landed = land(&t, 0, &dir).unwrap();
        let body = std::fs::read_to_string(landed.trim()).unwrap();
        assert!(
            body.contains("[01:01] me: Zullen we mergen?\n\n[01:05] others: Klinkt goed."),
            "{body}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_silent_system_channel_is_no_news_and_a_silent_mic_is_refused() {
        let dir = scratch("silent");
        let quiet = Channel {
            source: Source::System,
            segments: vec![],
            silent: true,
        };
        let t = transcript(vec![seg(0, "Hallo.")], Some(quiet));
        let landed = land(&t, 0, &dir).unwrap();
        assert_eq!(landed, "Hallo.", "nobody else spoke, so it is a dictation");

        let mut deaf = transcript(vec![], None);
        deaf.channels[0].silent = true;
        assert!(land(&deaf, 0, &dir)
            .unwrap_err()
            .to_string()
            .contains("Microphone"));
        let nothing = transcript(vec![], None);
        assert!(land(&nothing, 0, &dir)
            .unwrap_err()
            .to_string()
            .contains("no speech"));
    }

    #[test]
    fn a_path_with_a_space_is_quoted_and_a_plain_one_is_not() {
        assert_eq!(shell_quote("/a/b.md"), "/a/b.md");
        assert_eq!(
            shell_quote("/Users/k/Library/Application Support/x.md"),
            "'/Users/k/Library/Application Support/x.md'"
        );
        assert_eq!(shell_quote("/a/it's.md"), "'/a/it'\\''s.md'");
    }

    #[test]
    fn utc_dates_land_on_the_right_day() {
        assert_eq!(utc(0), ("1970-01-01".into(), "00:00".into()));
        // 2024-02-29 23:59 UTC, a leap day.
        assert_eq!(
            utc(1_709_251_140_000),
            ("2024-02-29".into(), "23:59".into())
        );
    }
}
