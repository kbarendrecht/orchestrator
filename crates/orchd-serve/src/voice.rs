//! Local voice: a record button per session, transcribed on this Mac.
//!
//! **Opt-in, and macOS on Apple Silicon only.** Off by default: nothing is
//! downloaded, no mic is opened and no button is drawn until `host.json`'s
//! `voice` is on. Whisper large-v3-turbo on Metal is what makes a Stop affordable
//! (about 21x realtime on an M5 Pro); an Intel Mac or a Linux box would get a
//! button that takes longer than the meeting did.
//!
//! This module is the host's half: where the models live, fetching them, and the
//! one recording the app may have going. Capture is the desktop shell's
//! (`desktop/src/voice.rs`), because the mic grant is the app's; transcribing is
//! `orch transcribe`, a one-shot child, so a Metal crash takes only it and its 2 GB
//! is back the moment it exits.

use std::io::Read;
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

/// The speech model. Measured against Parakeet TDT 0.6B on FLEURS: 6.5% Dutch WER
/// against 10.3%, at the same speed and less than half the memory.
pub const WHISPER: ModelFile = ModelFile {
    name: "ggml-large-v3-turbo.bin",
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-large-v3-turbo.bin",
    sha256: "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69",
    size: 1_624_555_275,
};

/// whisper.cpp's own Silero VAD, so silence is skipped without an onnx runtime.
/// Without it Whisper fills a long pause with "Thank you." and the like.
pub const VAD: ModelFile = ModelFile {
    name: "ggml-silero-v5.1.2.bin",
    url: "https://huggingface.co/ggml-org/whisper-vad/resolve/9ffd54a1e1ee413ddf265af9913beaf518d1639b/ggml-silero-v5.1.2.bin",
    sha256: "29940d98d42b91fbd05ce489f3ecf7c72f0a42f027e4875919a28fb4c04ea2cf",
    size: 885_098,
};

pub const MODELS: [ModelFile; 2] = [WHISPER, VAD];

/// `<config root>/voice/`: the models, and `recordings/` under it.
pub fn dir() -> Result<PathBuf> {
    Ok(orchd::config::Config::config_dir()?.join("voice"))
}

/// Where a long transcript is written.
pub fn recordings_dir() -> Result<PathBuf> {
    Ok(dir()?.join("recordings"))
}

fn partial(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".partial");
    PathBuf::from(name)
}

/// Does the file at `path` hash to `expected`? Streams it: the model is 1.6 GB.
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

/// Both models are in place. Their size is what is checked here, not their hash:
/// the hash was checked before the rename, and rehashing 1.6 GB per poll is not a
/// status read.
pub fn ready_in(dir: &Path) -> bool {
    MODELS.iter().all(|m| {
        std::fs::metadata(dir.join(m.name)).is_ok_and(|meta| meta.len() == m.size)
    })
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

/// Start fetching whatever model is missing, unless a fetch is already running.
/// Returns at once; [`status`] reports the progress.
pub fn fetch() -> Result<()> {
    let dir = dir()?;
    if ready_in(&dir) {
        return Ok(());
    }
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
    Ok(())
}

/// Fetch one file into `<name>.partial`, check its hash, then rename it in place.
///
/// **`curl -C -`**, so a download stopped halfway (the box unticked, the app
/// quit, the wifi gone) picks up where it was instead of starting the 1.6 GB over.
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
        bail!("{} did not match its pinned hash, so it was thrown away", model.name);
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

/// The "remove model" button: stop any fetch and delete the models and their
/// partials. Recordings are left alone; they are yours, not the model's.
pub fn remove() -> Result<()> {
    cancel();
    let dir = dir()?;
    for model in MODELS {
        let path = dir.join(model.name);
        for p in [partial(&path), path] {
            match std::fs::remove_file(&p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("removing {}", p.display())),
            }
        }
    }
    with_fetch(|f| f.error = None);
    Ok(())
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
        assert!(!sha256_matches(&path, VAD.sha256).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ready_needs_every_model_at_its_size() {
        let dir = std::env::temp_dir().join(format!("orchd-voice-ready-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!ready_in(&dir));
        std::fs::write(dir.join(VAD.name), vec![0u8; VAD.size as usize]).unwrap();
        assert!(!ready_in(&dir), "the speech model is still missing");
        std::fs::write(dir.join(WHISPER.name), b"short").unwrap();
        assert!(!ready_in(&dir), "a truncated model is not ready");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
