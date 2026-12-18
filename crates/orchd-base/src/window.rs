//! The seam between the daemon and whatever window is showing it.
//!
//! The SPA is served over http on 127.0.0.1, which Tauri treats as a *remote*
//! origin: `window.__TAURI__` and the whole IPC bridge are gated behind a
//! capability that has to name the origin, port and all. Our port is decided at
//! bind time and can fall back to an ephemeral one, so that origin is not
//! knowable when the capability is compiled in.
//!
//! Rather than fight that, the SPA asks the daemon — same origin, same token,
//! same code path as every other button in the UI — and the daemon asks the
//! window through this trait. The desktop crate implements it against Tauri's
//! Rust window API; headless orchd leaves it unset and the routes then refuse
//! with `no native window attached` — a 400 and a sentence, like every other
//! refusal here, which is exactly right for a browser tab that has no window to
//! control. (This said "404" for a long time and never did: the route exists, so
//! the answer is a refusal rather than a missing path.)

use serde::Deserialize;

/// What the chrome in the top bar can ask of its window.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WindowCmd {
    Minimize,
    ToggleMaximize,
    Close,
    /// Quit and come back, so every session is respawned.
    ///
    /// Here rather than in a seam of its own because it is `Close` with an
    /// intention: the daemon owns the ptys and takes them with it either way, and
    /// only the shell knows how to start the process again. Upgrading the agent is
    /// what wants it — mise repoints the install, but a `claude` already running is
    /// still the old build, and the only way onto the new one is a fresh spawn.
    Restart,
    /// `Restart`, but into the installed app an upgrade from a build in a
    /// checkout just put in place, rather than into this build again.
    ///
    /// Skipped by the parser, so no word in a URL can name a program to run: the
    /// host builds this one, and only after `update::is_installed_app` agrees.
    #[serde(skip)]
    RestartInto(std::path::PathBuf),
    /// Hand the drag to the compositor. Sent once the pointer has **moved** with
    /// the button down — never on the press itself.
    ///
    /// **On macOS asking too early aborts the process.** `start_dragging` posts a
    /// message the event loop drains later, and tao's `drag_window` then hands
    /// AppKit's *current* event to `performWindowDragWithEvent:`, which accepts
    /// nothing but a mouse event. A keyDown is type 10, and the Objective-C
    /// exception takes the whole process — the app and every session with it.
    ///
    /// tao tries to substitute a synthetic mouse-down and **its guard does not
    /// fire**: `tao-0.35.3` compares the event type against `0x15`, which is 21,
    /// while `NSEventTypeApplicationDefined` is 15. Read from the vendored source,
    /// and worth knowing before anyone concludes the guards below are redundant.
    ///
    /// So the rule for any page that draws a titlebar: **arm on mousedown, ask on
    /// mousemove**. Both pages that do have paid for it separately — the board in
    /// `2990237`, `firstrun.html` four days later, because it draws its own chrome
    /// rather than sharing `app.js`. If a third ever appears, it needs the same
    /// threshold.
    ///
    /// **The shell refuses it outright** when AppKit is not on a mouse event, which
    /// is what actually closes this — the page-side threshold keeps the request
    /// inside a gesture, but it crosses HTTP and can still arrive after the gesture
    /// ended. `desktop/src/main.rs`'s `start_dragging` has that half.
    StartDrag,
    /// Same, for the invisible strips along the window edges.
    ///
    /// A frameless window loses the WM's resize border along with the rest of
    /// the decorations, so the app has to put it back or the window is stuck at
    /// whatever size it opened.
    StartResize(ResizeEdge),
    /// Bring the window to the front, for a deep link clicked in another app.
    Focus,
}

/// Which edge or corner the pointer grabbed.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResizeEdge {
    North,
    NorthEast,
    East,
    SouthEast,
    South,
    SouthWest,
    West,
    NorthWest,
}

/// Implemented by the desktop shell.
///
/// `Send + Sync` because the caller is an axum handler on some tokio worker,
/// not the UI thread; implementations are responsible for getting themselves
/// back to the main thread if their toolkit demands it.
pub trait WindowControl: Send + Sync {
    fn dispatch(&self, cmd: WindowCmd) -> anyhow::Result<()>;

    /// Raise the native folder dialog and wait for an answer.
    ///
    /// **Here rather than on [`WindowCmd`]**, which is fire-and-forget: adding a
    /// checkout needs the folder back, and a command that cannot answer would need
    /// a second channel to say what was picked. A dialog belongs to a window
    /// anyway — it is the same seam, not a new one.
    ///
    /// `None` for a cancelled dialog and for a host with no native window, which
    /// is a browser tab. The caller's own text box is the way in there, so this
    /// refusing is not an error.
    ///
    /// Blocking, and called from a blocking context: the implementation marshals
    /// the dialog to its own UI thread and waits for the callback.
    fn pick_folder(&self) -> Option<std::path::PathBuf> {
        None
    }

    /// Raise the native file dialog for an image, starting in `start`, and wait.
    /// Same terms as [`Self::pick_folder`]: `None` for a cancel and for a browser
    /// tab, blocking, from a blocking context.
    fn pick_image(&self, start: &std::path::Path) -> Option<std::path::PathBuf> {
        let _ = start;
        None
    }

    /// Start the record button's capture, writing `mic.wav` (and `system.wav`
    /// where it can) into `dir` as 16 kHz mono.
    ///
    /// **Here, on the window, because the mic is the app's.** macOS grants the
    /// microphone to the process that asks, so the capture runs in the process that
    /// owns the window and macOS names Orchestrator in the prompt. A browser tab
    /// and a platform without capture refuse, which is the default.
    fn voice_start(&self, dir: &std::path::Path) -> anyhow::Result<()> {
        let _ = dir;
        anyhow::bail!("voice needs the macOS app")
    }

    /// Stop the capture and finish its files. Blocking, from a blocking context.
    fn voice_stop(&self) -> anyhow::Result<()> {
        anyhow::bail!("voice needs the macOS app")
    }
}

/// How the window wants its chrome drawn, handed to the SPA at page load.
///
/// This is a rendering instruction, not a platform check: the SPA has no
/// business sniffing the user agent to decide where the close button goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chrome {
    /// A browser tab. The OS draws nothing; neither do we.
    None,
    /// Frameless. We draw minimise/maximise/close at the right of the top bar.
    Custom,
    /// macOS with an overlay titlebar: the real traffic lights are floating
    /// over our top-left, so we draw no buttons and inset the left instead.
    Overlay,
}

impl Chrome {
    pub fn as_str(self) -> &'static str {
        match self {
            Chrome::None => "none",
            Chrome::Custom => "custom",
            Chrome::Overlay => "overlay",
        }
    }
}

/// The path segment a titlebar sends, as a command.
///
/// **Here rather than in a handler module**, because two servers parse it: the
/// host, and the bootstrap server that serves the same chrome before a daemon
/// exists. They dispatch differently — the bootstrap one has no [`WindowControl`]
/// to refuse — but they must accept exactly the same words, or a button works on
/// one page and 400s on the other. It lived in `orchd::api`, which neither of them
/// is, and which has no window.
pub fn parse_cmd(cmd: &str) -> Option<WindowCmd> {
    serde_json::from_value(serde_json::Value::String(cmd.to_string())).ok()
}

/// The same for a resize edge.
pub fn parse_resize_edge(edge: &str) -> Option<ResizeEdge> {
    serde_json::from_value(serde_json::Value::String(edge.to_string())).ok()
}
