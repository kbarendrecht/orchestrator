//! The host: the page, the window, and the list of checkouts.
//!
//! **The host is not a daemon.** A daemon manages exactly one checkout — its
//! sessions, its worktrees, its git, its PRs — and knows nothing about any other.
//! The host serves the one page, owns the one window, and knows which checkouts
//! are open. Those were the same thing while there was one checkout, and `orchd`
//! was built that way.
//!
//! Nothing here knows what a session is, and that is the boundary to keep. A host
//! that learned the session model would be the conflation coming back.
//!
//! **What this module owns**: the page and its assets, the window handle, the set
//! of open checkouts, and the four commands that change that set — add, close,
//! reopen and the folder dialog. Each open checkout is a child `orchd` on its own
//! port with its own token, and [`HostFile`] is what makes the set survive a
//! launch. A solo `orchd` mounts this into its own router and is its own host,
//! which is why nothing here assumes an app.
//!
//! Two things the eventual shape needs that are visible here already. The page
//! carries the checkout list rather than fetching it, because a page cannot ask
//! for a token it has not been given — the same reason `GET /` has never been
//! token-gated. And `/api/host/checkouts` exists beside that substitution rather
//! than instead of it, because a checkout added after the page loaded, or one that
//! restarted and minted a new token, cannot be in a page that was already served.

use anyhow::Context;
use axum::extract::{Path as UrlPath, State};
use axum::http::{header, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use orchd::window;
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orchd::window::WindowControl;

/// How long a daemon has to stay up for its next death to count as a new problem.
///
/// A start is ~1.3 s on a real repo, including a network fetch, so anything that
/// dies inside this window died *of starting* — a config this build refuses, an
/// untrusted `mise.toml`, a checkout whose directory went away. Past it, the
/// daemon plainly could start, and whatever killed it is worth one more try.
const HEALTHY_UPTIME: Duration = Duration::from_secs(60);

/// How many band colours the page has (`--co-1` to `--co-8` in `app.css`, and
/// `BAND_NAMES` in `badges.js`): a picked band above it would draw no colour at all.
const BANDS: u8 = 8;

/// One open checkout, as the page needs to see it.
///
/// `token` is in here because the page holds one per checkout: every call names
/// the daemon it is for, and each daemon compares the token against its own. It is
/// the same value as the host's while one process serves both.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "serve.d.ts")
)]
pub struct Checkout {
    /// Canonical path, which is also the identity: `main_checkout` is resolved in
    /// [`orchd::config::Config::parse`], and comparing an unresolved path against
    /// a resolved one silently matches nothing.
    pub path: String,
    /// What to call this checkout on screen. Not a key — see [`Checkout::path`].
    ///
    /// Usually the last path component. **The parent segment is prefixed when two
    /// open checkouts share a leaf** (`work/app` beside `play/app`), because the
    /// leaf alone is the name in the rail header, the identity chip and every
    /// message that says which checkout an action lands in — and two rows reading
    /// `app` make all three useless. Only on a collision: a longer name in a 290px
    /// rail is a cost most installs should not pay.
    ///
    /// Computed over the whole set by [`name_the_set`], so it changes when the set
    /// does: closing the checkout that collided gives the other its short name
    /// back.
    pub name: String,
    /// Where its daemon answers.
    pub port: u16,
    /// What that daemon wants in `x-orch-token`.
    pub token: String,
    /// False for a checkout whose daemon is down. Always true while the only
    /// daemon is the process serving this page: a host cannot outlive itself.
    pub live: bool,
    /// The repository this checkout's daemon polls, `owner/name`, when it has one.
    ///
    /// The key [`Host::add_checkout`] refuses a second checkout on — see
    /// [`polled_repo`] for why it is this value and not the `Repos` pair. `None`
    /// for a checkout with no matching remote, and two of those are allowed:
    /// refusing them would refuse every local-only checkout after the first.
    pub repo: Option<String>,
    /// The other open checkout polling the same repository, when there is one.
    ///
    /// **A clash `add` could not see.** `add` derives the identity from whatever
    /// config exists; the daemon derives it from the real `upstream_remote` and
    /// reports it, which is the only authoritative answer. A disagreement between
    /// the two is named here rather than tolerated in silence — the two daemons
    /// cannot see each other's fix runs, and nothing else would ever say so.
    pub clash: Option<String>,
    /// The band colour you picked for it, 1 to [`BANDS`], or `None` for a hue the
    /// page draws from the path. From [`Label`].
    pub band: Option<u8>,
    /// A colour of your own, `#rrggbb`, picked with the system's colour picker in
    /// place of a band. From [`Label`]; the page mixes the badge's fill and ink
    /// from it the way the bands' were mixed.
    pub colour: Option<String>,
    /// The badge style you picked, or `None` for auto: the project's image when
    /// [`Checkout::image`] has one, else its GitHub owner's avatar, else the
    /// gradient. From [`Label`].
    pub icon: Option<IconStyle>,
    /// Where the page loads the project's image, when one was picked or found in
    /// the checkout ([`find_image`]). Carries the file's mtime, so a changed logo
    /// is a new URL rather than a stale cache.
    pub image: Option<String>,
    /// The file [`Checkout::image`] serves, relative to the checkout when it is
    /// inside it, so the settings page can say which one auto found.
    pub image_file: Option<String>,
    /// The image file you picked, for the settings page to name. From [`Label`].
    pub icon_file: Option<String>,
}

/// A badge style you picked over auto.
///
/// The two drawn ones are generated in the page from a hash of the name, so a
/// project with no image of its own gets one too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "serve.d.ts")
)]
pub enum IconStyle {
    /// Two hues and the initial. Also what auto falls back to.
    Gradient,
    /// A mirrored pixel grid, no letters.
    Identicon,
    /// The GitHub owner's avatar, skipping an image auto found in the project.
    Avatar,
}

/// What you called a checkout and which colour you gave it, keyed on its path in
/// [`HostFile::labels`].
///
/// **The host's, not the checkout's**: the name is how this window shows the
/// folder, so renaming it changes nothing on disk and nothing another tool sees.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Label {
    /// Shown in place of the folder name. `None` keeps the computed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 1 to [`BANDS`], the band palette. `None` is a hue drawn from the path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band: Option<u8>,
    /// A colour of your own, `#rrggbb`, in place of a band. Setting one clears the
    /// other: a project wears one colour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<String>,
    /// A badge style you picked over auto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<IconStyle>,
    /// An image you picked for the badge, an absolute path. Anywhere on disk: a
    /// folder with no logo of its own is the case this exists for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file: Option<String>,
}

/// What one call to [`Host::label_checkout`] changes. Each field left `None`
/// keeps what is stored; an empty string clears it.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct LabelChange {
    #[serde(default)]
    pub name: Option<String>,
    /// 1 to [`BANDS`], or 0 for the order's band.
    #[serde(default)]
    pub band: Option<u8>,
    /// `#rrggbb`.
    #[serde(default)]
    pub colour: Option<String>,
    /// `gradient`, `identicon`, or `auto`.
    #[serde(default)]
    pub icon: Option<String>,
    /// An absolute path to an image.
    #[serde(default)]
    pub icon_file: Option<String>,
}

/// The image a badge shows, and the mtime that versions its URL.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Image {
    file: PathBuf,
    version: u64,
}

/// What the host owns.
pub struct Host {
    /// The page's token. One per host; a child daemon mints its own and reports
    /// it, which is why [`Checkout`] carries one rather than the page assuming
    /// this value everywhere.
    pub token: String,
    /// The port the page is served on, for the Host and Origin rules.
    pub port: u16,
    /// The native window, when there is one.
    ///
    /// **Here rather than on `AppState`**, which is where it lived: the titlebar
    /// drives the window over authenticated HTTP, and the process that serves the
    /// page is the one that can hold a Tauri handle. A checkout's daemon is about
    /// to stop being that process, and a handle it could never use is a field that
    /// reads as "this daemon might have a window".
    /// **A `std::sync::Mutex`, not tokio's**, and that is a decision rather than
    /// habit: the observer thread in [`orchd::child`] is a plain `std::thread` —
    /// it has to be, because it owns a blocking `wait()` — and it is the thing
    /// that reports a checkout down. An async lock would need a runtime handle
    /// smuggled onto that thread. Every critical section here is a map or vector
    /// update with no `await` in it, so a blocking lock is both correct and
    /// cheaper.
    window: Mutex<Option<Arc<dyn WindowControl>>>,
    /// Every open checkout, in the order they were opened.
    checkouts: Mutex<Vec<Checkout>>,
    /// The child processes behind them, keyed on the checkout path.
    ///
    /// Separate from [`Self::checkouts`] because they have different lifetimes: a
    /// row survives its daemon dying (that is what `live: false` is for, and what
    /// `reopen` acts on), while the handle does not.
    children: Mutex<HashMap<PathBuf, Arc<orchd::child::Child>>>,
    /// Which checkouts have already spent their one restart.
    ///
    /// Bounded to one retry: a first death is worth a free recovery, and a
    /// checkout that kills its daemon twice is a checkout to look at rather than
    /// to keep restarting — every restart runs `auto_resume`, so a crash loop
    /// respawns agents nobody asked for.
    ///
    /// **Cleared by a long life, not by a successful start.** It used to be
    /// cleared whenever a start reached its ready line, which is every start — so
    /// the bound could never bite and a daemon that died on boot was restarted
    /// forever. A daemon that ran for [`HEALTHY_UPTIME`] and then died is a
    /// different event from one that died at once, and that is the distinction
    /// worth keeping: the first gets its retry back, the second does not.
    retried: Mutex<HashMap<PathBuf, bool>>,
    /// When each checkout's current daemon started, so a death can be told from a
    /// failure to start.
    started: Mutex<HashMap<PathBuf, Instant>>,
    /// Which key the app's own chords wear, and whether the page draws its own
    /// titlebar. Told to the page, never sniffed.
    chrome: orchd::window::Chrome,
    /// Whether the window behind the page is see-through, so the pane can say what
    /// lowering the opacity will do. Read once, with the port — the flag is a
    /// property of the window that was built, and that window outlives the page.
    see_through: bool,
    /// Announces the checkout list whenever it changes.
    ///
    /// **Because the page's substituted copy goes stale the moment anything
    /// happens.** A checkout added, closed, restarted on a new port with a new
    /// token, or gone down — none of those can be in a page that was already
    /// served, and the alternative to a socket is reloading the page, which takes
    /// every terminal in every checkout down with it.
    ///
    /// A `broadcast` of the whole list rather than a delta, for the reason the
    /// snapshot socket gives: the list is small, whole state cannot half-apply,
    /// and a dropped message costs freshness rather than correctness.
    changes: tokio::sync::broadcast::Sender<Vec<Checkout>>,
    /// Files a deep link asked for (`link`), sent to the page on the same socket.
    links: tokio::sync::broadcast::Sender<crate::link::OpenFile>,
    /// A link that arrived with no page to take it — the one that launched the
    /// app, most often. The first page to connect gets it.
    pending_link: Mutex<Option<crate::link::OpenFile>>,
    /// Folders `orch open` asked the page to open, and the one held when no page
    /// was connected, the way [`Host::open_link`] holds a link.
    projects: tokio::sync::broadcast::Sender<String>,
    pending_project: Mutex<Option<String>>,
    /// [`HostFile::labels`], read once at start and written through
    /// [`Host::label_checkout`], so naming the set never reads a file.
    labels: Mutex<std::collections::BTreeMap<String, Label>>,
    /// Each checkout's badge image, keyed on its path, found by [`find_image`]
    /// when the checkout opens or its label changes. Held here so naming the set
    /// and serving the image never touch the disk to find it.
    images: Mutex<HashMap<String, Image>>,
    /// The update offered at launch, while the page is asking (`launch_update`).
    launch_update: Mutex<Option<crate::launch_update::Pending>>,
    /// Every checkout's sessions as one list, for a phone ([`crate::phone`]).
    sessions: Arc<crate::session_list::Sessions>,
    /// This host where a phone can reach it.
    relay: Arc<crate::relay::Relay>,
}

/// Lock, and survive a poisoning.
///
/// A `std::sync::Mutex` stays poisoned for the life of the process once a thread
/// panics holding it, and unwrapping the guard turns that into a second panic —
/// in the **host**, which owns every checkout's child process. One panic anywhere
/// under one of these locks would therefore take every open checkout down with
/// it, which is the one failure this process must not have.
///
/// Recovering is safe because of what the locks hold: a vector of rows, two maps
/// and an `Option<Arc>`, each updated by whole assignments and `insert`/`remove`.
/// There is no half-applied state a panic can leave behind — unlike a structure
/// with an invariant spanning two fields, which is what poisoning exists for.
fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| {
        // Said out loud, because recovering silently makes "the host kept going"
        // an inference rather than a fact. The panic itself is already in the log
        // — `install_panic_hook` writes it — and this is the line that connects
        // the two.
        tracing::warn!("recovered a poisoned lock; a thread panicked holding it");
        poisoned.into_inner()
    })
}

impl Host {
    pub fn new(token: String, port: u16, chrome: orchd::window::Chrome) -> Arc<Self> {
        let sessions = Arc::<crate::session_list::Sessions>::default();
        Arc::new(Host {
            token,
            port,
            window: Mutex::new(None),
            checkouts: Mutex::new(Vec::new()),
            children: Mutex::new(HashMap::new()),
            retried: Mutex::new(HashMap::new()),
            started: Mutex::new(HashMap::new()),
            chrome,
            see_through: see_through_window(),
            // Small: a subscriber that falls this far behind is a page that has
            // stopped reading, and the list it eventually gets is the current one.
            changes: tokio::sync::broadcast::channel(16).0,
            links: tokio::sync::broadcast::channel(4).0,
            pending_link: Mutex::new(None),
            projects: tokio::sync::broadcast::channel(4).0,
            pending_project: Mutex::new(None),
            labels: Mutex::new(read_host_file().map(|f| f.labels).unwrap_or_default()),
            images: Mutex::new(HashMap::new()),
            launch_update: Mutex::new(None),
            relay: Arc::new(crate::relay::Relay::new(
                sessions.clone(),
                orchd::config::Config::config_dir().ok(),
            )),
            sessions,
        })
    }

    /// Open a file a deep link named, in whichever page is showing.
    ///
    /// Held when no page is connected yet, and raised to the front either way: a
    /// link is clicked somewhere else, and a file opening behind that window is a
    /// link that looks like it did nothing.
    pub fn open_link(&self, file: crate::link::OpenFile) {
        match self.links.send(file.clone()) {
            Ok(pages) => tracing::info!(path = %file.path, pages, "a link went to the page"),
            Err(_) => {
                tracing::info!(path = %file.path, "a link is held until a page connects");
                *locked(&self.pending_link) = Some(file);
            }
        }
        if let Some(control) = self.window() {
            if let Err(e) = control.dispatch(orchd::window::WindowCmd::Focus) {
                tracing::debug!("could not raise the window for a link: {e:#}");
            }
        }
    }

    /// Open a folder as a project in whichever page is showing: `orch open`.
    ///
    /// The page decides what that means, the way the rail's Open project does: an
    /// open checkout is switched to, anything else goes through the review. Held
    /// when no page is connected, and the window is raised either way, because the
    /// command was typed in another window.
    pub fn open_project(&self, path: String) {
        if self.projects.send(path.clone()).is_err() {
            *locked(&self.pending_project) = Some(path);
        }
        if let Some(control) = self.window() {
            if let Err(e) = control.dispatch(orchd::window::WindowCmd::Focus) {
                tracing::debug!("could not raise the window for a project: {e:#}");
            }
        }
    }

    /// Give the host its native window. Called once, by whichever process has one.
    pub fn attach_window(&self, control: Arc<dyn WindowControl>) {
        *locked(&self.window) = Some(control);
    }

    /// Put an update on offer for the launch page, and hand back where the answer
    /// arrives. The launch blocks on it, before any checkout starts.
    pub fn offer_launch_update(
        &self,
        offer: orchd::update::LaunchOffer,
    ) -> std::sync::mpsc::Receiver<crate::launch_update::Answer> {
        let (answer, answered) = std::sync::mpsc::channel();
        *locked(&self.launch_update) = Some(crate::launch_update::Pending {
            offer,
            answer,
            installing: false,
        });
        answered
    }

    /// Add or replace a checkout's entry, keyed on the path.
    ///
    /// Replace rather than push, because a restarted daemon is the same checkout
    /// on a new port with a new token, and two rows for one path is the shape
    /// where the page picks whichever it happened to render.
    pub fn record(&self, checkout: Checkout) {
        let mut open = locked(&self.checkouts);
        match open.iter_mut().find(|c| c.path == checkout.path) {
            Some(existing) => *existing = checkout,
            None => open.push(checkout),
        }
        name_the_set(&mut open, &locked(&self.labels), &locked(&self.images));
        drop(open);
        self.announce();
    }

    pub fn checkouts(&self) -> Vec<Checkout> {
        locked(&self.checkouts).clone()
    }

    /// Tell every open page what the list is now.
    ///
    /// Called from every path that changes it. A send with no subscribers is not
    /// an error — the app's own window may not have loaded the page yet.
    fn announce(&self) {
        let now = self.checkouts();
        let at = |c: &Checkout| crate::session_list::At {
            path: c.path.clone(),
            name: c.name.clone(),
            port: c.port,
            token: c.token.clone(),
            live: c.live,
            badge: crate::session_list::Badge {
                identicon: c.icon == Some(IconStyle::Identicon),
                band: c.band,
                colour: c.colour.clone(),
            },
        };
        self.sessions.set_checkouts(now.iter().map(at).collect());
        let _ = self.changes.send(now);
    }

    /// Open every remembered checkout, each on its own thread.
    ///
    /// **Nothing waits for the slowest one.** A start is a network `git fetch`
    /// away from slow, and opened in series N checkouts hold the window at the
    /// splash for N × that — the 90 s hold the branch this replaces could produce.
    /// Each row appears the moment its daemon answers, and a checkout still
    /// starting is simply not in the list yet.
    ///
    /// A checkout that will not start is logged and kept as a down row, never
    /// fatal: one bad path must not cost the window. Returns when every attempt has
    /// finished, so the caller can hand the window over knowing the list is
    /// settled.
    pub fn open_remembered(self: &Arc<Self>, checkouts: &[PathBuf]) {
        let mut opening = Vec::new();
        for checkout in checkouts {
            let host = self.clone();
            let checkout = checkout.clone();
            opening.push(std::thread::spawn(move || {
                if let Err(e) = host.open_checkout(&checkout) {
                    tracing::error!(checkout = %checkout.display(), "could not open: {e:#}");
                    host.record_down(&checkout);
                }
            }));
        }
        for handle in opening {
            let _ = handle.join();
        }
        // **Back into the order they were asked for.** They start concurrently, so
        // the rows land in the order the daemons happened to answer — and the rail
        // draws them in list order, so an install would re-shuffle its own rail on
        // every launch for no reason a person could see.
        self.reorder(checkouts);
        // After, not before: the sweep skips what is open, and reading that from
        // the rows means it cannot race a start that has not recorded itself yet.
        sweep_checkout_dirs(checkouts);
    }

    /// Look up a checkout's badge image again and hold the answer for
    /// [`name_the_set`] and the icon route. The caller announces.
    ///
    /// Blocking file IO, a handful of `stat`s: called where a checkout opens and
    /// where its label changes, both already off the runtime.
    pub(crate) fn refresh_image(&self, path: &str) {
        let picked = locked(&self.labels)
            .get(path)
            .and_then(|l| l.icon_file.clone());
        match find_image(Path::new(path), picked.as_deref().map(Path::new)) {
            Some(image) => locked(&self.images).insert(path.to_string(), image),
            None => locked(&self.images).remove(path),
        };
    }

    /// The badge image for an icon URL's key, while its checkout is open.
    fn image_for(&self, key: &str) -> Option<PathBuf> {
        let open = locked(&self.checkouts);
        locked(&self.images)
            .iter()
            .find(|(path, _)| image_key(path) == key && open.iter().any(|c| &c.path == *path))
            .map(|(_, image)| image.file.clone())
    }

    /// Rename a checkout, or give it a colour or an icon. `name` empty, `band` 0,
    /// `icon` `auto` and `icon_file` empty each go back to the computed answer.
    /// Written to the host file, then applied to the open set and announced, so the
    /// rail redraws with it.
    ///
    /// **The labels lock is held across the write**, so a rename and a recolour
    /// sent close together cannot each start from the label before the other and
    /// store it back without the other's half. Released before `checkouts` is
    /// taken, which is the order `name_the_set`'s callers take the two in.
    ///
    /// Blocking file IO: called through `run_blocking`.
    pub fn label_checkout(&self, path: &str, change: &LabelChange) -> anyhow::Result<()> {
        {
            let mut labels = locked(&self.labels);
            let mut label = labels.get(path).cloned().unwrap_or_default();
            if let Some(name) = &change.name {
                let name = name.trim();
                label.name = (!name.is_empty()).then(|| name.to_string());
            }
            if let Some(band) = change.band {
                anyhow::ensure!(
                    band <= BANDS,
                    "a band is 1 to {BANDS}, or 0 for the automatic one"
                );
                label.band = (band > 0).then_some(band);
                label.colour = None;
            }
            // "" clears it, back to the band.
            if let Some(colour) = &change.colour {
                let colour = colour.trim().to_ascii_lowercase();
                anyhow::ensure!(
                    colour.is_empty() || is_hex_colour(&colour),
                    "a colour is #rrggbb, got {colour}"
                );
                label.colour = (!colour.is_empty()).then_some(colour);
                if label.colour.is_some() {
                    label.band = None;
                }
            }
            if let Some(icon) = &change.icon {
                label.icon = match icon.as_str() {
                    "auto" => None,
                    "gradient" => Some(IconStyle::Gradient),
                    "identicon" => Some(IconStyle::Identicon),
                    "avatar" => Some(IconStyle::Avatar),
                    other => {
                        anyhow::bail!("an icon is auto, gradient, identicon or avatar, got {other}")
                    }
                };
            }
            // "" clears it, back to what the checkout has of its own.
            if let Some(file) = &change.icon_file {
                let file = file.trim();
                anyhow::ensure!(
                    file.is_empty() || image_file(Path::new(file)).is_some(),
                    "{file} is not an image this can show: svg, png, ico, webp or jpg, under 1 MB"
                );
                label.icon_file = (!file.is_empty()).then(|| file.to_string());
            }
            update_host_file(|file| put_label(&mut file.labels, path, label.clone()))?;
            put_label(&mut labels, path, label);
        }
        self.refresh_image(path);
        let mut open = locked(&self.checkouts);
        name_the_set(&mut open, &locked(&self.labels), &locked(&self.images));
        drop(open);
        self.announce();
        Ok(())
    }

    /// Put the rows in the order a person dragged them into, and remember it.
    ///
    /// **Server-side, not in the browser.** The host already owns the set and the
    /// order it opens them in, so keeping the order anywhere else would be a
    /// second answer to one question — and the app and a browser tab would
    /// disagree about a rail they are both looking at. `host.json` is the same
    /// file that decides what opens at all.
    ///
    /// Paths it does not name keep their relative order, at the end: a reorder
    /// racing an `add` must not drop the checkout that just arrived.
    pub fn order_checkouts(&self, order: &[PathBuf]) {
        self.reorder(order);
        self.remember();
    }

    /// Put the rows in the given order, keeping any the caller did not name.
    fn reorder(&self, order: &[PathBuf]) {
        let wanted: Vec<String> = order
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        locked(&self.checkouts).sort_by_key(|c| {
            wanted
                .iter()
                .position(|w| *w == c.path)
                .unwrap_or(usize::MAX)
        });
        self.announce();
    }

    /// Write the open list to the host file.
    ///
    /// Best effort and logged: a list that cannot be written costs the *next*
    /// launch its checkouts, and refusing the `add` that could not be recorded
    /// would cost this one. Called from `add` and `close`, which are the only two
    /// things that change the set — a restart replaces a daemon, not a row.
    fn remember(&self) {
        let open: Vec<PathBuf> = self
            .checkouts()
            .into_iter()
            .map(|c| PathBuf::from(c.path))
            .collect();
        remember_checkouts(&open);
    }

    /// The native window, when one is attached.
    fn window(&self) -> Option<Arc<dyn WindowControl>> {
        locked(&self.window).clone()
    }

    /// The pid of a checkout's daemon, while there is one.
    ///
    /// **Not on [`Checkout`]**, which is what the page sees and has no use for a
    /// pid. This is for a log line and for a test that needs to kill a daemon the
    /// way a crash would.
    pub fn pid_of(&self, checkout: &Path) -> Option<u32> {
        locked(&self.children).get(checkout).map(|c| c.pid)
    }

    /// Mark a checkout's row down, keeping the row.
    ///
    /// The row is where `reopen` lives, so dropping it would leave a checkout you
    /// opened with nothing to press. `live: false` is the difference between "this
    /// checkout is gone" and "this checkout's daemon is gone".
    fn mark_down(&self, checkout: &Path) {
        let path = checkout.to_string_lossy();
        if let Some(row) = locked(&self.checkouts).iter_mut().find(|c| c.path == path) {
            row.live = false;
        }
        locked(&self.children).remove(checkout);
        self.announce();
    }

    /// Record a remembered checkout whose daemon would not start, as a down row.
    ///
    /// **The same shape a death at runtime leaves** ([`Self::mark_down`]), because
    /// it is the same fact: a checkout you opened whose daemon is not running. It
    /// used to leave no row at all, so there was nothing to `reopen` — and since
    /// [`Self::remember`] writes the rows, the next add, close or reorder wrote
    /// `host.json` without it and one bad boot forgot a checkout for good.
    ///
    /// Port 0 and no token: there is no daemon to reach, and the page dials a down
    /// row the way it dials one whose daemon died, which is to fail and wait for
    /// the list to change.
    fn record_down(&self, checkout: &Path) {
        self.refresh_image(&checkout.to_string_lossy());
        self.record(Checkout {
            path: checkout.to_string_lossy().into_owned(),
            name: String::new(),
            port: 0,
            token: String::new(),
            live: false,
            repo: None,
            clash: None,
            band: None,
            colour: None,
            icon: None,
            image: None,
            image_file: None,
            icon_file: None,
        });
    }

    /// Start a checkout's daemon and record it.
    ///
    /// The observer this arms is what makes a death visible, and it is armed by
    /// `child::launch` before it returns — the same rule
    /// `spawn::watch_session_exit` follows for a pty.
    ///
    /// **A death that was not asked for is restarted once.** A death that *was*
    /// asked for is not, which is the whole reason [`orchd::child::Child::stop`]
    /// sets its flag before it signals: without that a `close` would restart the
    /// daemon it just stopped, and a restart runs `auto_resume`.
    pub fn open_checkout(self: &Arc<Self>, checkout: &Path) -> anyhow::Result<()> {
        self.open_checkout_with(&orchd::child::daemon_binary(), checkout, false)
    }

    /// The same, with the daemon binary named — see [`orchd::child::launch_at`]
    /// for why that split exists.
    pub fn open_checkout_with(
        self: &Arc<Self>,
        exe: &Path,
        checkout: &Path,
        no_resume: bool,
    ) -> anyhow::Result<()> {
        let origin = format!("http://127.0.0.1:{}", self.port);
        // Its own state directory, handed over as `ORCHD_CONFIG_DIR` — the one
        // variable that relocates *every* durable thing at once, which is why two
        // checkouts cannot end up sharing a `sessions.json` or a hook settings
        // file by somebody forgetting one of them.
        let state = ensure_checkout_dir(checkout)?;
        let host = self.clone();
        let exe_again = exe.to_path_buf();
        let child = orchd::child::launch_at(
            exe,
            checkout,
            &origin,
            &state,
            no_resume,
            move |path, asked, code| {
                host.mark_down(path);
                if asked {
                    return;
                }
                // A daemon that ran a while and then died is not a daemon that will
                // not start. It has earned the free recovery back.
                let lived = locked(&host.started).remove(path).map(|at| at.elapsed());
                if lived.is_some_and(|d| d >= HEALTHY_UPTIME) {
                    locked(&host.retried).remove(path);
                }
                let spent = locked(&host.retried).insert(path.to_path_buf(), true);
                if spent == Some(true) {
                    tracing::error!(
                        checkout = %path.display(),
                        code = code.unwrap_or(-1),
                        "the checkout's daemon died twice; leaving it down"
                    );
                    return;
                }
                tracing::warn!(
                    checkout = %path.display(),
                    code = code.unwrap_or(-1),
                    "the checkout's daemon died; restarting it once"
                );
                // A restart resumes: the person asked for an empty start once, when
                // they added the checkout, and a crash is not them asking again.
                // What they declined stays declined because the daemon wrote that
                // answer to its store before it reported ready — see `no_resume` in
                // `crate::start`.
                if let Err(e) = host.open_checkout_with(&exe_again, path, false) {
                    tracing::error!(checkout = %path.display(), "the restart failed: {e:#}");
                }
            },
        )?;

        locked(&self.started).insert(checkout.to_path_buf(), Instant::now());
        // **The host owns `recent.json`.** A hosted child's config dir is its own
        // checkout directory, so a child writing this would leave one single-entry
        // list per checkout — see the matching arm in `crate::start`. Best effort:
        // a list that cannot be written is not a reason to fail an open.
        if let Err(e) = crate::firstrun::record_recent(checkout) {
            tracing::warn!("could not record the recent checkout: {e:#}");
        }
        self.refresh_image(&checkout.to_string_lossy());
        self.record(Checkout {
            path: checkout.to_string_lossy().into_owned(),
            name: checkout
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| checkout.to_string_lossy().into_owned()),
            port: child.ready.port,
            token: child.ready.token.clone(),
            live: true,
            // **The child's answer, not the host's guess.** [`add_checkout`]
            // derives the identity from whatever config exists to refuse the
            // ordinary case before a process is spawned; the daemon knows its real
            // `upstream_remote` and reports what it will actually poll. This is the
            // only place the authoritative answer exists, so the row carries it.
            repo: child.ready.repo.clone(),
            clash: None,
            band: None,
            colour: None,
            icon: None,
            image: None,
            image_file: None,
            icon_file: None,
        });
        self.note_repo_clash(checkout);
        locked(&self.children).insert(checkout.to_path_buf(), Arc::new(child));
        Ok(())
    }

    /// Open a checkout the person just chose, or say why not.
    ///
    /// **Three refusals, and each names itself**, because the page shows the
    /// sentence and a refusal nobody can act on is worse than none:
    ///
    ///  - **The same path twice.** One checkout is one row; a second row for one
    ///    path is the shape where the page renders whichever it happened to reach.
    ///  - **Containment, in either direction.** A candidate under an open checkout,
    ///    and an open checkout under the candidate. Both give one object store two
    ///    daemons — and the reversed case is real rather than theoretical, since
    ///    [`crate::firstrun::validate`] accepts any directory where `.git` exists
    ///    and a worktree's `.git` is a file.
    ///  - **A repository already open**, keyed on [`polled_repo`] — see there for
    ///    why that value and not the `Repos` pair.
    ///
    /// The candidate is validated first, which is what resolves it: comparing an
    /// unresolved path against the resolved ones already in the list matches
    /// nothing, and on macOS `/tmp` is a symlink so that is the normal case.
    ///
    /// `resume` is the person's answer to the question [`Added::Ask`] poses, and
    /// `None` means they have not been asked yet.
    pub fn add_checkout(
        self: &Arc<Self>,
        candidate: &Path,
        resume: Option<bool>,
        settings: Option<&crate::firstrun::Overrides>,
    ) -> std::result::Result<Added, String> {
        let info = crate::firstrun::validate(candidate)?;
        let path = PathBuf::from(&info.path);
        self.vacancy_for(&path)?;

        // Derived before the spawn so an ordinary clash costs no process. The
        // child's own answer replaces this one on the row — it knows its real
        // `upstream_remote` and this does not.
        let wanted = polled_repo(&path);
        if let Some(clash) = self.holder_of_repo(wanted.as_deref(), &path) {
            return Err(format!(
                "{} is already open, and it is a checkout of the same repository ({}).                  Two daemons polling one repository cannot see each other's fix runs.",
                clash.path,
                wanted.unwrap_or_default()
            ));
        }

        // **A close keeps a checkout's records, so a re-add has to ask.** Closing a
        // checkout is a statement about the window; resuming months-old
        // conversations because a path came back is the resurrection this design
        // spent a flag on avoiding. An ordinary app restart still resumes silently
        // — the ask is on this path only, deliberately: a restart is the same
        // window coming back, while an add is a decision you just made.
        let waiting = resumable_sessions(&path);
        let resume = match resume {
            Some(chosen) => chosen,
            None if waiting > 0 => {
                return Ok(Added::Ask {
                    path: info.path,
                    sessions: waiting,
                })
            }
            None => true,
        };

        /* The review's answers, into this checkout's own state directory and before
        its daemon reads them. Non-fatal, the way the first-run write always was: a
        failure here loses the edits rather than the open, since `load_or_init`
        still writes a sensible default for the checkout.

        `ensure_checkout_dir` rather than the root `config.json` this used to go to.
        That file is one checkout's — it is copied into a per-checkout directory
        once, when it names that checkout — so a review answered for the *second*
        checkout had nowhere to land, which is why the step only ever ran on a fresh
        install. */
        if let Some(ov) = settings {
            match ensure_checkout_dir(&path)
                .and_then(|dir| crate::firstrun::write_config_in(&dir, &path, ov))
            {
                Ok(()) => tracing::info!(checkout = %path.display(), "wrote the reviewed settings"),
                Err(e) => tracing::warn!("could not write the reviewed settings: {e:#}"),
            }
            crate::firstrun::set_up_mise(&path, ov);
        }
        self.open_checkout_with(&orchd::child::daemon_binary(), &path, !resume)
            .map_err(|e| format!("{e:#}"))?;
        let opened = self
            .checkouts()
            .into_iter()
            .find(|c| c.path == info.path)
            .ok_or_else(|| "the checkout started and then vanished from the list".to_string())?;
        self.remember();
        Ok(Added::Opened { checkout: opened })
    }

    /// The path half of [`add_checkout`]'s refusals: same path, and containment
    /// either way. Split out because `reopen` needs the same answer for a row that
    /// is already in the list, minus its own entry.
    fn vacancy_for(&self, path: &Path) -> std::result::Result<(), String> {
        for open in self.checkouts() {
            let other = PathBuf::from(&open.path);
            if other == path {
                return Err(format!("{} is already open.", open.path));
            }
            if path.starts_with(&other) {
                return Err(format!(
                    "That folder is inside {}, which is already open. One git object                      store cannot have two daemons.",
                    open.path
                ));
            }
            if other.starts_with(path) {
                return Err(format!(
                    "That folder contains {}, which is already open. One git object                      store cannot have two daemons.",
                    open.path
                ));
            }
        }
        Ok(())
    }

    /// The open checkout that already polls `repo`, ignoring `except`.
    ///
    /// `None` for `repo` never clashes: a checkout with no matching remote has no
    /// repository identity, and refusing two of those would refuse every
    /// local-only checkout after the first.
    fn holder_of_repo(&self, repo: Option<&str>, except: &Path) -> Option<Checkout> {
        let repo = repo?;
        self.checkouts()
            .into_iter()
            .find(|c| c.repo.as_deref() == Some(repo) && Path::new(&c.path) != except)
    }

    /// Close a checkout: stop its daemon and drop its row.
    ///
    /// **Symmetric, down to the last one.** Any checkout, including the one you are
    /// looking at and including the only one — an empty host is the first-run page,
    /// which `firstrun::serve` already is. A refusal at N=1 would be the one place
    /// symmetry broke, and the switcher's deletion rests on close being symmetric.
    ///
    /// **Session records are left alone.** Closing a checkout is a statement about
    /// the window, not a decision about its conversations, and the transcripts a
    /// record points at are the only remaining copy once a worktree is gone. The
    /// resurrection that worries about is stopped at `add` instead, where a re-add
    /// of a path whose `sessions.json` still holds live records asks first.
    pub fn close_checkout(&self, checkout: &Path) -> bool {
        let stopped = self.stop_checkout(checkout);
        let path = checkout.to_string_lossy();
        {
            let mut open = locked(&self.checkouts);
            open.retain(|c| c.path != path);
            // The set shrank, so a name that was only long because of a collision
            // gets its short form back.
            name_the_set(&mut open, &locked(&self.labels), &locked(&self.images));
            // The other half of a clash goes with it: a warning naming a checkout
            // that is no longer open is a warning nobody can act on.
            for row in open
                .iter_mut()
                .filter(|c| c.clash.as_deref() == Some(&path))
            {
                row.clash = None;
            }
        }
        // A closed checkout that is opened again deserves its free recovery back:
        // the retry count is about a daemon that will not stay up, not about a
        // path you once closed.
        locked(&self.retried).remove(checkout);
        locked(&self.started).remove(checkout);
        self.remember();
        self.announce();
        stopped
    }

    /// Start the daemon for a checkout whose row is down.
    ///
    /// The row is what `reopen` acts on, which is why [`Self::mark_down`] keeps it.
    /// Refuses a row that is already live rather than starting a second daemon for
    /// one checkout — the instance lock would refuse that anyway, but it would
    /// refuse it as a failed launch a minute later.
    pub fn reopen_checkout(self: &Arc<Self>, checkout: &Path) -> std::result::Result<(), String> {
        let path = checkout.to_string_lossy().into_owned();
        let row = self.checkouts().into_iter().find(|c| c.path == path);
        match row {
            Some(row) if row.live => Err(format!("{} is already running.", row.path)),
            Some(_) => {
                // The retry the last two deaths spent. A reopen is a person saying
                // to try again, so it is worth the same free recovery a first
                // start gets.
                locked(&self.retried).remove(checkout);
                self.open_checkout(checkout).map_err(|e| format!("{e:#}"))
            }
            None => Err(format!("{path} is not open.")),
        }
    }

    /// Name the other checkout polling this one's repository, if the daemon's own
    /// answer turned out to clash with a row already open.
    ///
    /// Both rows are marked, because neither is more at fault than the other and a
    /// warning on one of two is a warning you can dismiss by looking at the wrong
    /// one.
    fn note_repo_clash(&self, checkout: &Path) {
        let path = checkout.to_string_lossy().into_owned();
        let mut open = locked(&self.checkouts);
        let Some(mine) = open
            .iter()
            .find(|c| c.path == path)
            .and_then(|c| c.repo.clone())
        else {
            return;
        };
        let other = open
            .iter()
            .find(|c| c.path != path && c.repo.as_deref() == Some(mine.as_str()))
            .map(|c| c.path.clone());
        let Some(other) = other else { return };
        tracing::warn!(
            checkout = %path,
            other = %other,
            repo = %mine,
            "two open checkouts poll one repository; their fix runs cannot see each other"
        );
        for row in open.iter_mut() {
            if row.path == path {
                row.clash = Some(other.clone());
            } else if row.path == other {
                row.clash = Some(path.clone());
            }
        }
        drop(open);
        self.announce();
    }

    /// Stop a checkout's daemon, keeping its row.
    ///
    /// Every stop path goes through here so the flag is always set before the
    /// signal. Returns whether there was a daemon to stop.
    pub fn stop_checkout(&self, checkout: &Path) -> bool {
        let child = locked(&self.children).get(checkout).cloned();
        match child {
            Some(child) => {
                child.stop();
                true
            }
            None => false,
        }
    }

    /// Stop every checkout's daemon, concurrently, on one deadline.
    ///
    /// Concurrent because quit must not be N × the grace: each child's own
    /// `shutdown` is the only thing that reaches its sessions, and those run in
    /// parallel with each other already.
    pub fn stop_all(&self) {
        let children: Vec<_> = locked(&self.children).values().cloned().collect();
        let mut waiting = Vec::new();
        for child in children {
            waiting.push(std::thread::spawn(move || child.stop()));
        }
        for handle in waiting {
            let _ = handle.join();
        }
    }
}

/// The Host, Origin and token rules, on the host's own port.
///
/// The policy comes from [`orchd::api`] rather than being restated: `host_allowed`
/// and `origin_ok` are the two functions with the tests around them, and a second
/// spelling of one rule is how the two halves of a guard drift apart. What differs
/// is only which arms can apply — nothing here is a hook, and no agent calls the
/// host, so a request with no Origin passes on the same two grounds a page has: it
/// is a GET, or it carries the token.
async fn guard(
    State(host): State<Arc<Host>>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let headers = req.headers();
    let host_header = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let path = req.uri().path().to_string();
    if !orchd::api::host_allowed(host_header, host.port) {
        // Said out loud for the reason `orchd::api::guard` says it: the caller gets
        // three words and cannot tell which of the three rules turned it down.
        tracing::warn!(%path, host = host_header, "refused: host is not the host's");
        return (StatusCode::FORBIDDEN, "bad host").into_response();
    }
    let origin = headers.get("origin").and_then(|v| v.to_str().ok());
    let token_ok = headers
        .get("x-orch-token")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t == host.token);
    let is_get = req.method() == axum::http::Method::GET;
    if !orchd::api::origin_ok(origin, host.port, None, false, is_get, token_ok) {
        tracing::warn!(%path, origin = origin.unwrap_or("-"), "refused: origin is not the host's");
        return (StatusCode::FORBIDDEN, "bad origin").into_response();
    }
    // The page itself is deliberately not token-gated: it is where the token comes
    // from. Everything that changes something is.
    if !is_get && !token_ok {
        tracing::warn!(%path, "refused: no host token, or the wrong one");
        return (StatusCode::UNAUTHORIZED, "bad token").into_response();
    }
    next.run(req).await
}

/// What an `add` did, or what it needs answered first.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "added", rename_all = "snake_case")]
pub enum Added {
    /// The checkout is open and its daemon reported ready.
    ///
    /// **A named field rather than a newtype, because the tag is internal.** With
    /// `Opened(Checkout)` serde flattens the row's own keys into the same object
    /// as `added`, so the answer was `{"added":"opened","name":…,"port":…}` and the
    /// page's `result.checkout.name` read `undefined` — a `TypeError` in the one
    /// place a person had just picked a folder and was waiting to be told it
    /// worked. Nothing typed it: the route hand-builds its JSON and `callHost`
    /// answers `any`, so neither `check-web` nor a Rust test could see it.
    Opened { checkout: Checkout },
    /// This path's `sessions.json` still holds conversations that were live when
    /// it was last closed. Ask, then call again with the answer.
    Ask { path: String, sessions: usize },
}

/// How many of a closed checkout's sessions would come back if it were resumed.
///
/// **Read as JSON rather than through `store::load`**, which resolves its own path
/// from the process-global config dir — this is a *different* checkout's store, and
/// the host has no business relocating a process-wide variable to read one file.
/// The same two conditions `auto_resume` applies, because a number that disagrees
/// with what resuming would actually do is worse than no number: live at the last
/// write, and a conversation behind it.
fn resumable_sessions(checkout: &Path) -> usize {
    let Ok(dir) = checkout_dir(checkout) else {
        return 0;
    };
    let Ok(raw) = std::fs::read_to_string(dir.join("sessions.json")) else {
        return 0;
    };
    let Ok(records) = serde_json::from_str::<Vec<serde_json::Value>>(&raw) else {
        return 0;
    };
    records
        .iter()
        .filter(|r| r["was_live"] == true && r["had_a_turn"] == true)
        .count()
}

// --- the host's own file ----------------------------------------------------

/// What the host remembers between launches.
///
/// **Its own file, beside the checkouts rather than inside one.** Each checkout's
/// `config.json` belongs to its daemon and follows `ORCHD_CONFIG_DIR`; this is the
/// one thing that is the *host's*, and a host that kept its list in a checkout
/// would lose the list with the checkout.
///
/// Deliberately not built in Stage 2, because nothing read it then and a seam with
/// no subscriber is what this refactor exists to remove.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HostFile {
    /// Every checkout that was open, in the order they were opened. The app opens
    /// these again at launch.
    #[serde(default)]
    pub checkouts: Vec<String>,
    /// How long a closed checkout's derived state is kept, in days. `0` turns the
    /// sweep off, the way it already does for worktrees.
    ///
    /// A setting rather than a constant because the number is a judgement about
    /// your own habits, and this repo has written that judgement down once
    /// already: `worktree_retention_days` defaults to 60 with a docblock arguing
    /// why — "clearly longer than anyone's memory of a branch". This follows it,
    /// so there is one number to learn rather than two.
    #[serde(default = "default_checkout_retention_days")]
    pub checkout_retention_days: u32,
    /// Whether the window is built see-through, so the theme's opacity can show
    /// the desktop behind the board.
    ///
    /// **Here rather than in `config.json`, and off by default, for two separate
    /// reasons.** The window belongs to the host — one window over every checkout —
    /// so a per-checkout file would have as many answers as you have checkouts open
    /// and no rule for which one wins. And a see-through window is a *compositor*
    /// feature: without one the surface behind the board is undefined rather than
    /// the desktop, so a machine that cannot do it would show a board you may not
    /// be able to read, and the pane that turns it off is in that board.
    ///
    /// It is read once, when the window is built, so changing it needs a restart.
    /// The theme's opacity is live and does the moment-to-moment work; this only
    /// decides whether anything is there to see.
    #[serde(default)]
    pub see_through_window: bool,
    /// Whether the app sends its daily usage ping. See [`crate::ping`] for what it
    /// sends and why.
    ///
    /// **On by default, and turned off from Settings → Other** (`/api/host/usage-ping`).
    /// Here rather than in `config.json` for the same reason as `see_through_window`:
    /// it is one answer for the install, not one per checkout. Read before every
    /// ping, so turning it off takes effect without a restart.
    #[serde(default = "default_usage_ping")]
    pub usage_ping: bool,
    /// Whether this Mac has the record button (`crate::voice`). Off by default,
    /// from Settings → App → Voice: turning it on downloads a 1.6 GB model, which
    /// nobody should get without asking. The install's, like `usage_ping`.
    #[serde(default)]
    pub voice: bool,
    /// What you renamed a checkout to and which colour you gave it, by path.
    /// Kept for a closed checkout too, so reopening it brings its name back.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub labels: std::collections::BTreeMap<String, Label>,
}

/// **Hand-written, because `derive(Default)` disagreed with serde and won.**
/// `checkout_retention_days` carries `#[serde(default = ...)]` of 60, and the
/// derive filled it with `u32::default()` — zero. `remember_checkouts` writes
/// `read_host_file().unwrap_or_default()`, so the very first `host.json` a machine
/// wrote pinned retention to 0 and the documented 60 never applied to anybody. It
/// erred toward keeping data, which is why nobody noticed; the next field to do
/// this may not.
///
/// One source for the number, so the two cannot disagree again — and
/// `the_two_defaults_agree` fails if a new field reintroduces the gap.
impl Default for HostFile {
    fn default() -> Self {
        Self {
            checkouts: Vec::new(),
            checkout_retention_days: default_checkout_retention_days(),
            see_through_window: false,
            usage_ping: default_usage_ping(),
            voice: false,
            labels: std::collections::BTreeMap::new(),
        }
    }
}

fn default_checkout_retention_days() -> u32 {
    60
}

fn default_usage_ping() -> bool {
    true
}

/// What a checkout's state directory holds that the daemon can rebuild.
///
/// **The sweep may delete only these.** `transcripts/` is the *only* remaining
/// copy of a conversation once a worktree is gone, and a session record survives
/// precisely because its archived transcript does — so deleting the directory
/// would drop both, which contradicts `close` leaving records alone and
/// `worktree::reap_old`'s stated intent ("the tree, never the conversation").
/// `sessions.json` stays for the same reason.
///
/// Nor can the safety be borrowed from that reaper: it is safe because it routes
/// through `teardown`, whose checks refuse a live session, a dirty tree, unpushed
/// work or an attached process. A directory of JSON has no such gate, so the rule
/// here is the narrow one — delete what is regenerated on the next start, and
/// nothing else.
pub const DERIVED: [&str; 3] = ["plugin", "hooks.json", "window.json"];

/// Point this process at the host's own config dir when it was handed a
/// checkout's.
///
/// Every session inherits its checkout daemon's `ORCHD_CONFIG_DIR`, which is
/// `<root>/checkouts/<key>`. An app started from a session pane, `/new` among
/// them, then took that directory as its root: it read a `host.json` listing one
/// checkout, so every other project was gone after the restart, and it nested
/// that one's state a level deeper. A dir set on purpose (`app-check`, the e2e
/// harness) is not a checkout's, and [`orchd::instance::host_config_dir`] leaves
/// it as it is.
///
/// A `set_var`, so call it before any thread exists.
pub fn take_the_hosts_config_dir() {
    let Ok(dir) = orchd::config::Config::config_dir() else {
        return;
    };
    let root = orchd::instance::host_config_dir(&dir);
    if root != dir {
        std::env::set_var("ORCHD_CONFIG_DIR", root);
    }
}

fn host_file() -> anyhow::Result<PathBuf> {
    Ok(orchd::config::Config::config_dir()?.join("host.json"))
}

/// The host file as it stands, or `None` when there is none to read.
///
/// A file that will not parse is **moved aside** and then reads as absent: the
/// cost is one forgotten list, and refusing to start over it would cost the
/// window. Moved rather than ignored because [`remember_checkouts`] writes
/// `read_host_file().unwrap_or_default()` — so ignoring it in place meant the
/// next add or close overwrote the only copy of the list and every hand-set key
/// with defaults. `host.json.corrupt` is there to recover from.
fn read_host_file() -> Option<HostFile> {
    let path = host_file().ok()?;
    let raw = std::fs::read_to_string(&path).ok()?;
    match serde_json::from_str(&raw) {
        Ok(file) => Some(file),
        Err(e) => {
            orchd::atomic::set_aside(&path, &e);
            None
        }
    }
}

/// The checkouts to open at launch.
///
/// **Falls back to `config.json`'s `main_checkout` when there is no file**, which
/// is every install that predates this: the app has always opened exactly one
/// checkout, and reading that as an empty list would show a first-run page to
/// somebody who configured a project months ago. The first `add` or `close`
/// writes the file, and from then on it is the answer.
pub fn remembered_checkouts() -> Vec<PathBuf> {
    match read_host_file() {
        Some(file) => file.checkouts.into_iter().map(PathBuf::from).collect(),
        None => orchd::config::Config::existing()
            .map(|cfg| vec![cfg.main_checkout])
            .unwrap_or_default(),
    }
}

/// Store a label, or drop it when it holds nothing: the file and the map in
/// memory keep one rule, so a cleared label leaves no empty entry in either.
fn put_label(labels: &mut std::collections::BTreeMap<String, Label>, path: &str, label: Label) {
    if label == Label::default() {
        labels.remove(path);
    } else {
        labels.insert(path.to_string(), label);
    }
}

/// Give every checkout a display name, disambiguating any that collide.
///
/// The leaf, or `<parent>/<leaf>` for a leaf two or more open checkouts share.
/// Over the whole set rather than per row, because "is this name ambiguous" is a
/// question about the set — the same reason the colour band is assigned that way.
///
/// One level of parent only. A pair that collides at two levels
/// (`a/x/app`, `b/x/app`) is rarer than the cost of a name that grows without
/// bound, and the full path is on the row's tooltip either way.
///
/// A [`Label`] you set wins over both, and its band rides on the row.
fn name_the_set(
    checkouts: &mut [Checkout],
    labels: &std::collections::BTreeMap<String, Label>,
    images: &HashMap<String, Image>,
) {
    let leaf = |p: &str| {
        Path::new(p)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.to_string())
    };
    let mut seen: HashMap<String, usize> = HashMap::new();
    for c in checkouts.iter() {
        *seen.entry(leaf(&c.path)).or_default() += 1;
    }
    for c in checkouts.iter_mut() {
        let short = leaf(&c.path);
        let shared = seen.get(&short).is_some_and(|n| *n > 1);
        let parent = Path::new(&c.path)
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned());
        c.name = match (shared, parent) {
            (true, Some(parent)) => format!("{parent}/{short}"),
            // Nothing to prefix — a checkout at the filesystem root, which no real
            // one is. The short name is still better than nothing.
            _ => short,
        };
        let label = labels.get(&c.path);
        if let Some(name) = label.and_then(|l| l.name.clone()) {
            c.name = name;
        }
        c.band = label.and_then(|l| l.band);
        c.colour = label.and_then(|l| l.colour.clone());
        c.icon = label.and_then(|l| l.icon);
        c.icon_file = label.and_then(|l| l.icon_file.clone());
        c.image = images
            .get(&c.path)
            .map(|i| format!("/api/host/icon/{}?v={}", image_key(&c.path), i.version));
        c.image_file = images.get(&c.path).map(|i| {
            let file = i.file.strip_prefix(&c.path).unwrap_or(&i.file);
            file.to_string_lossy().into_owned()
        });
    }
}

/// Where a project's own image usually is, most specific first.
///
/// **A short list of conventions, not a search.** A monorepo holds dozens of
/// logos (one per app, per brand, per email template), and any rule that walks the
/// tree picks one of them at random. `.idea/icon.svg` is JetBrains' project icon,
/// the one file whose whole job is this; the rest is where a site or an app keeps
/// its own. A checkout whose logo lives elsewhere gets the gradient, and the
/// settings page can point at the file.
const IMAGE_SPOTS: &[&str] = &[".idea/icon", "icon", "logo", "favicon"];
const IMAGE_DIRS: &[&str] = &["", "public", "static", "assets", "app"];
const IMAGE_EXTENSIONS: &[&str] = &["svg", "png", "ico", "webp", "jpg", "jpeg"];
/// Larger than any icon, and small enough that serving it is never a cost.
const IMAGE_MAX_BYTES: u64 = 1024 * 1024;

/// A checkout's badge image: the one you picked when it is still there, else the
/// first of [`IMAGE_SPOTS`] in [`IMAGE_DIRS`] that exists.
///
/// A picked file that went away falls back to the lookup rather than to nothing,
/// so a deleted logo costs the badge its picture and nothing more.
fn find_image(checkout: &Path, picked: Option<&Path>) -> Option<Image> {
    if let Some(image) = picked.and_then(image_file) {
        return Some(image);
    }
    for dir in IMAGE_DIRS {
        for spot in IMAGE_SPOTS {
            // `.idea/icon` is a root path, and only means something there.
            if spot.contains('/') && !dir.is_empty() {
                continue;
            }
            for ext in IMAGE_EXTENSIONS {
                let file = checkout.join(dir).join(format!("{spot}.{ext}"));
                if let Some(image) = image_file(&file) {
                    return Some(image);
                }
            }
        }
    }
    None
}

/// The file as a badge image, when it is one: a known extension, a regular file,
/// and under [`IMAGE_MAX_BYTES`].
fn image_file(file: &Path) -> Option<Image> {
    image_type(file)?;
    let meta = std::fs::metadata(file).ok()?;
    if !meta.is_file() || meta.len() > IMAGE_MAX_BYTES {
        return None;
    }
    let version = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    Some(Image {
        file: file.to_path_buf(),
        version,
    })
}

/// The content type for an image extension this serves, and `None` for the rest.
fn image_type(file: &Path) -> Option<&'static str> {
    let ext = file.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        _ => return None,
    })
}

/// The icon URL's name for a checkout: a hash of its path, so the URL carries no
/// path to encode and names nothing about the disk.
fn image_key(path: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// `#rrggbb`, the one form the colour input gives and the page mixes from.
fn is_hex_colour(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// Write the checkouts to open next launch.
///
/// **The rows, not what started.** A checkout whose daemon refused to start keeps
/// its row and stays in the file, because dropping it would mean one bad boot
/// silently forgets a checkout you opened on purpose. Only `close` takes one out.
///
/// Best effort and logged: a list that cannot be written costs the *next* launch
/// its checkouts, and refusing the `add` that could not be recorded would cost
/// this one.
pub fn remember_checkouts(checkouts: &[PathBuf]) {
    let open = checkouts
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    if let Err(e) = update_host_file(|file| file.checkouts = open) {
        tracing::error!("could not record the open checkouts: {e:#}");
    }
}

/// Held for the whole of one read-change-write of the host file.
static HOST_FILE_WRITE: Mutex<()> = Mutex::new(());

/// Change the host file: read it, apply `change`, write it back. Blocking file IO.
///
/// **The one writer, and it holds a lock.** Every field is a read-change-write of
/// the whole file, because rebuilding it from what one caller knows is how a
/// setting nobody touched disappears. Two of those at once lose one: a checkout
/// add racing the usage-ping checkbox either dropped the new checkout or turned
/// the ping back on behind the person who had just turned it off.
///
/// **No file starts from what [`remembered_checkouts`] would open**, not from an
/// empty list. An install that predates the file opens `config.json`'s checkout,
/// and a first write that only meant to set the ping used to pin that to nothing.
fn update_host_file(change: impl FnOnce(&mut HostFile)) -> anyhow::Result<()> {
    let _held = locked(&HOST_FILE_WRITE);
    let mut file = read_host_file().unwrap_or_else(|| HostFile {
        checkouts: remembered_checkouts()
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
        ..HostFile::default()
    });
    change(&mut file);
    let text = serde_json::to_string_pretty(&file)? + "\n";
    orchd::atomic::write(&host_file()?, text.as_bytes())
}

/// The retention the host file names, in days.
/// Whether the window should be built see-through. See [`HostFile::see_through_window`].
pub fn see_through_window() -> bool {
    read_host_file().is_some_and(|f| f.see_through_window)
}

/// Whether the daily usage ping may be sent. See [`HostFile::usage_ping`].
///
/// No file is the default, which is on: a machine that has not written `host.json`
/// yet has not turned anything off.
pub fn usage_ping() -> bool {
    read_host_file().map_or_else(default_usage_ping, |f| f.usage_ping)
}

/// Turn the daily usage ping on or off. Blocking file IO.
///
/// **An error, not a logged shrug**, unlike `remember_checkouts`: this answers a
/// checkbox, and a checkbox that stays ticked over a write that failed says the
/// opposite of what the file holds.
pub fn set_usage_ping(on: bool) -> anyhow::Result<()> {
    update_host_file(|file| file.usage_ping = on)
}

/// Whether the record button is on. See [`HostFile::voice`].
pub fn voice() -> bool {
    read_host_file().is_some_and(|f| f.voice)
}

/// Turn the record button on or off. An error rather than a log line, for the
/// reason [`set_usage_ping`] gives.
pub fn set_voice(on: bool) -> anyhow::Result<()> {
    update_host_file(|file| file.voice = on)
}

fn checkout_retention_days() -> u32 {
    read_host_file().map_or_else(default_checkout_retention_days, |f| {
        f.checkout_retention_days
    })
}

/// Drop the regenerable state of checkouts nobody has opened in a long time.
///
/// `<config dir>/checkouts/` is append-only otherwise: a full skills-plugin copy
/// and a hook settings file per checkout ever tried, and every one of those is
/// rewritten on the next start of the daemon that owns it.
///
/// **It never touches a conversation** — see [`DERIVED`] for what that rules out
/// and why. A directory left holding only `transcripts/` and `sessions.json` is
/// the expected outcome, and the log says how much was left and where.
///
/// Age is the directory's most recent write, not its creation: a checkout you
/// worked in last week is recent however long ago it was first opened.
pub fn sweep_checkout_dirs(open: &[PathBuf]) {
    let days = checkout_retention_days();
    if days == 0 {
        return;
    }
    let Ok(root) = orchd::config::Config::config_dir().map(|d| d.join("checkouts")) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    let keep: Vec<PathBuf> = open.iter().filter_map(|p| checkout_dir(p).ok()).collect();
    let cutoff = std::time::Duration::from_secs(u64::from(days) * 24 * 60 * 60);
    let mut swept = 0usize;
    let mut kept = 0usize;
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() || keep.contains(&dir) {
            continue;
        }
        if last_write(&dir).is_none_or(|age| age < cutoff) {
            continue;
        }
        let mut removed_any = false;
        for name in DERIVED {
            let target = dir.join(name);
            let gone = if target.is_dir() {
                std::fs::remove_dir_all(&target)
            } else if target.exists() {
                std::fs::remove_file(&target)
            } else {
                continue;
            };
            match gone {
                Ok(()) => removed_any = true,
                Err(e) => tracing::warn!("could not remove {}: {e}", target.display()),
            }
        }
        if removed_any {
            swept += 1;
        }
        // What is left is the half that is nobody's to delete automatically.
        if dir.join("transcripts").exists() || dir.join("sessions.json").exists() {
            kept += 1;
        }
    }
    if swept > 0 {
        tracing::info!(
            "swept the regenerable state of {swept} checkout(s) unopened for {days} days; \
             {kept} still hold conversations, in {}",
            root.display()
        );
    }
}

/// How long ago anything under `dir` was last written.
///
/// One level deep, which is where every file the daemon writes lives; a
/// transcripts archive underneath it does not change the answer, because a
/// checkout whose daemon has not run has not written one either.
fn last_write(dir: &Path) -> Option<std::time::Duration> {
    let newest = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| e.metadata().ok()?.modified().ok())
        .chain(std::fs::metadata(dir).ok().and_then(|m| m.modified().ok()))
        .max()?;
    newest.elapsed().ok()
}

/// The repository a checkout's daemon would poll, `owner/name`.
///
/// **The key [`Host::add_checkout`] refuses a second checkout on, and it is the
/// polled repository rather than the `Repos` pair.** `Repos` is
/// `{ upstream, fork }`, and `upstream_remote` defaults to `origin` — so a parent
/// clone on defaults derives `{acme/mono, acme/mono}` while a fork checkout
/// derives `{acme/mono, you/mono}`. Unequal pairs, so a rule keyed on the pair
/// would allow both, and both would then poll `acme/mono`. That is the hazard
/// itself: "one live fix run per PR" reads *this* daemon's `automation.json` and
/// `branch_busy` reads *this* daemon's workspaces, so two force-pushing runs
/// against one head ref is reachable and neither guard can see the other.
///
/// **A guess, deliberately.** The authoritative answer needs that checkout's own
/// `upstream_remote`, which lives in the `config.json` the host may be about to
/// create — so this reads whatever config already exists (a re-add has one) and
/// falls back to the default remote. The daemon re-derives with the real value and
/// reports it on its ready line. This one refuses the ordinary case before a
/// process is spawned; that one is the answer the row carries.
///
/// `None` when no remote gives it one, which is an ordinary local-only checkout.
pub fn polled_repo(checkout: &Path) -> Option<String> {
    let cfg = checkout_dir(checkout)
        .ok()
        .and_then(|dir| orchd::config::Config::existing_at(&dir.join("config.json")));
    if let Some(repo) = cfg.as_ref().and_then(|c| c.repo.clone()) {
        return Some(repo);
    }
    let remote = cfg
        .as_ref()
        .map_or("origin", |c| c.upstream_remote.as_str());
    let url = orchd::forge::remote_url(checkout, remote)?;
    orchd::forge::repo_from_remote(&url).map(|(o, n)| format!("{o}/{n}"))
}

/// Where one checkout's durable state lives.
///
/// `<config dir>/checkouts/<leaf>-<hash>` — see [`orchd::instance::checkout_key`]
/// for why the hash is over the checkout path alone. The instance lock is taken
/// in this same directory, by a hosted child and a terminal `orchd --main` alike.
pub fn checkout_dir(checkout: &Path) -> anyhow::Result<PathBuf> {
    Ok(orchd::config::Config::config_dir()?
        .join("checkouts")
        .join(orchd::instance::checkout_key(checkout)))
}

/// Files in the config dir that a checkout must **not** inherit.
///
/// **A deny list, and that is the whole design.** This was an allow list of one
/// name — `config.json` — and everything else the daemon keeps beside it was
/// silently left behind: 28 sessions, the automation records and the story cache
/// (#17). Nothing was deleted and nothing said so either; the board simply opened
/// empty, which is the worst way for a migration to fail. An allow list gets that
/// wrong by *omission*, and it is wrong again the day somebody adds a file, which
/// is a day nobody will be looking at this function.
///
/// Inverted, the failure mode inverts with it: a new state file is carried without
/// anyone remembering, and the cost of a mistake here is a copied file somebody can
/// see and delete. Each name below is denied for its own reason, and none of them
/// is "we forgot":
///
/// - `checkouts` is the parent of the destination. Copying it is recursion.
/// - `host.json` belongs to the host, not to any checkout — a hosted child must not
///   write the host's files, and it must not carry one either.
/// - `hooks.json` names a **port**, and the whole point of a per-checkout daemon is
///   that the port is not shared. A copied one points a checkout's hooks at another
///   checkout's daemon.
/// - `instance.pid` is the file the single-instance `flock` is taken on. A copy of
///   it is a second file to lock, which is the one thing the lock exists to refuse.
/// - `ping.json` is the install's id for the usage ping. A copy would be harmless
///   today, since only the host pings, but it is the host's and nothing else's.
/// - `orchd.log*` is this process's own log, rotated per start.
///
/// Everything in [`DERIVED`] is denied too, and by reference rather than by being
/// written out again: that list is what the sweep may delete because the next start
/// rebuilds it, which is the same reason not to carry it — and two hand-kept copies
/// of one list is the shape this whole entry is about. `plugin` and `hooks.json`
/// come from there.
const NOT_INHERITED: [&str; 4] = ["checkouts", "host.json", "instance.pid", "ping.json"];

/// Whether one entry of the old config dir belongs to the checkout being seeded.
fn inherited(name: &str) -> bool {
    !NOT_INHERITED.contains(&name) && !DERIVED.contains(&name) && !name.starts_with("orchd.log")
}

/// Copy a file or a whole directory. `std::fs::copy` is files only, and
/// `transcripts/` is a directory the resume path reads.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        return Ok(());
    }
    std::fs::copy(from, to).map(|_| ())
}

/// Whether a destination file is safe to overwrite from the old config dir.
///
/// **Absent, or carrying nothing.** The plain seed only ever writes into a
/// directory that does not exist, so this question would not arise — but every
/// machine that already updated to v2026.9.14 has a directory that *does* exist,
/// holding the one file the old seed copied plus whatever the daemon has written
/// since. A fix that only helps fresh installs leaves those users to copy 28
/// sessions across by hand, which is what #17's workaround section is.
///
/// So the repair is allowed exactly where it can lose nothing: the file is not
/// there, or it is an empty JSON array or object. `[]` is what the new daemon wrote
/// over the empty rail, and an empty container has no content to destroy. Anything
/// with data in it is left alone and reported instead — a merge is not something a
/// migration gets to attempt.
fn safe_to_seed_over(dest: &Path) -> bool {
    match std::fs::read_to_string(dest) {
        Err(_) => !dest.exists(),
        Ok(body) => matches!(body.trim(), "" | "[]" | "{}"),
    }
}

/// Written once the seed has run, so it runs once per checkout and no more.
///
/// **Not "the directory exists", which is what the old one-shot keyed on.** That
/// test cannot tell a directory this build created from one v2026.9.14 created and
/// half-filled, so every machine that already updated was permanently past the only
/// chance to be seeded. A marker separates "seeded" from "present", which is the
/// distinction the bug turned out to need.
const SEED_MARKER: &str = ".seeded";

/// Make a checkout's state directory, seeding it from the old single config once.
///
/// **The layout move is a one-shot here rather than a `migrate.rs` rule**, and the
/// reason is worth keeping: that table's `apply` is
/// `fn(&mut Map<String, Value>) -> bool` and `config_file` ends in one write of that file,
/// so a rule there can rewrite keys inside one file and cannot create a directory
/// or write a sibling. Its shape would have been wrong too — `main_checkout` stays
/// at the root of every per-checkout file, so a rule keyed on that key would
/// re-fire on every start of every daemon, forever.
///
/// What it copies is everything the old config dir holds that is not in
/// [`NOT_INHERITED`] or [`DERIVED`], and only when the old `config.json` names
/// *this* checkout — a copy carries `main_checkout`, so seeding a second checkout
/// from it would hand that daemon the wrong tree, and the same argument covers its
/// sessions. The old files are left where they are, so an older build still finds
/// them and a downgrade keeps working; that is the same trade `store::OnDiskKind`
/// and the tracker names already make.
pub fn ensure_checkout_dir(checkout: &Path) -> anyhow::Result<PathBuf> {
    let dir = checkout_dir(checkout)?;
    std::fs::create_dir_all(&dir)?;
    if dir.join(SEED_MARKER).exists() {
        return Ok(dir);
    }

    let old = orchd::config::Config::config_dir()?;
    // Nothing to seed from is still a seeded checkout: marking it is what keeps
    // this from walking the old directory on every start for ever.
    let names_this_checkout = orchd::config::Config::existing_at(&old.join("config.json"))
        .is_some_and(|cfg| cfg.main_checkout == checkout);
    if names_this_checkout {
        seed_from(&old, &dir, checkout);
    }
    // A marker that will not write is not fatal: the cost is one repeated walk of a
    // small directory, and refusing to start a checkout over it is worse.
    if let Err(e) = std::fs::write(dir.join(SEED_MARKER), "") {
        tracing::warn!("could not mark {} as seeded: {e}", dir.display());
    }
    Ok(dir)
}

/// Copy the old config dir's state across, skipping what would lose something.
///
/// Failures are reported and never fatal: the daemon writes defaults and the user
/// has lost their settings, which is bad — but refusing to start a checkout at all
/// is worse, and the old files are still there to copy by hand.
fn seed_from(old: &Path, dir: &Path, checkout: &Path) {
    let entries = match std::fs::read_dir(old) {
        Ok(e) => e,
        Err(e) => {
            tracing::error!(
                "could not read {} to seed {}: {e}",
                old.display(),
                dir.display()
            );
            return;
        }
    };
    let (mut carried, mut kept) = (Vec::new(), Vec::new());
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !inherited(name) {
            continue;
        }
        let dest = dir.join(name);
        if !safe_to_seed_over(&dest) {
            kept.push(name.to_string());
            continue;
        }
        match copy_tree(&entry.path(), &dest) {
            Ok(()) => carried.push(name.to_string()),
            Err(e) => tracing::error!("could not seed {name} into {}: {e}", dir.display()),
        }
    }
    carried.sort();
    kept.sort();
    if !carried.is_empty() {
        tracing::info!(
            checkout = %checkout.display(),
            "copied the existing state into {}: {}",
            dir.display(),
            carried.join(", ")
        );
    }
    /* Said out loud, because this is the case a person has to act on: the old file
    holds work and the new one does too, so the daemon will not choose between
    them. Silence here is what #17 was — state on disk, a board that shows none
    of it, and nothing anywhere saying the two are different. */
    if !kept.is_empty() {
        tracing::warn!(
            checkout = %checkout.display(),
            "{} already had {} — the copies in {} were left alone; merge them by hand \
             if this checkout's state looks short",
            dir.display(),
            kept.join(", "),
            old.display()
        );
    }
}

/// A host serving on its own port.
///
/// Held by the caller for as long as the page should be reachable; dropping it
/// aborts the server task. The children are **not** in here — they are the host's,
/// because a restart replaces the child and not the server.
pub struct Serving {
    pub host: Arc<Host>,
    task: tokio::task::JoinHandle<()>,
    sessions: tokio::task::JoinHandle<()>,
    relay: tokio::task::JoinHandle<()>,
}

impl Serving {
    /// The URL that authenticates: the token is a query parameter exactly once, on
    /// the initial navigation, so it never has to be typed and never appears in a
    /// link anybody else could follow.
    pub fn url(&self) -> String {
        format!(
            "http://127.0.0.1:{}/?token={}",
            self.host.port, self.host.token
        )
    }
}

/// A fresh token for a server.
///
/// `secret::random_token` is the one implementation; this name is kept because
/// the host's callers read better for it. Two spellings of "a token" is the shape
/// where one of them quietly stops being random.
pub fn mint_token() -> String {
    orchd::secret::random_token()
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.task.abort();
        self.sessions.abort();
        self.relay.abort();
    }
}

/// The port the app serves the page on, and it has to be the same one every time.
///
/// **`localStorage` is keyed by origin, and a port is part of an origin.** So an
/// ephemeral port is a new, empty store on every launch — the theme, the rail
/// width, the drawer height, the wheel scale, the column widths and the session
/// order all reset, and the store the last launch wrote is orphaned rather than
/// overwritten. That was the shape here, and it read as a settings pane that does
/// not save: the write lands, on an origin the app will never visit again.
///
/// Next to the child daemon's 7777 ([`orchd::config`]'s `default_port`), which a
/// child tries first and falls back from — so the two cannot meet.
///
/// The cost is stated rather than mitigated: anything already on this port stops
/// the app from opening. A fallback would buy that back and give back the empty
/// store with it, which is the bug.
pub const PORT: u16 = 7788;

/// Overrides [`PORT`] for a test instance of the app, run next to the real one
/// with its own `ORCHD_CONFIG_DIR`. `0` takes a free port, which the log names.
///
/// Only the port, never the lock: a test instance still refuses a checkout that
/// another daemon serves, which is what keeps two agents out of one worktree.
/// Its `localStorage` starts empty on every run, which is the cost [`PORT`]
/// names and nothing a test needs.
pub const PORT_VAR: &str = "ORCHD_HOST_PORT";

/// The port the app serves on: [`PORT`], unless [`PORT_VAR`] names another.
pub fn port() -> u16 {
    std::env::var(PORT_VAR)
        .ok()
        .and_then(|p| p.trim().parse().ok())
        .unwrap_or(PORT)
}

/// Bind a loopback port and serve the page on it.
///
/// `port` of 0 takes an ephemeral one, which is what a test wants and what a
/// terminal-started host uses: it prints its own URL, so nothing has to predict
/// it. The app passes [`PORT`] instead, for the reason written there. The `Host`
/// is rebuilt with the port it actually got, because the Host and Origin rules
/// compare against it — a guard checking a port nothing is listening on refuses
/// everything, and says `bad host` while doing it.
pub async fn serve(
    token: String,
    port: u16,
    chrome: orchd::window::Chrome,
) -> anyhow::Result<Serving> {
    // Named, because a fixed port makes "address in use" reachable and io::Error
    // says only that much. The person reading it needs the number to find what
    // holds it.
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .with_context(|| format!("serving the page on 127.0.0.1:{port}"))?;
    let bound = listener.local_addr()?.port();
    let host = Host::new(token, bound, chrome);
    // Here because this is the one start both the app and `orchd --host` share,
    // and a child daemon never comes through it: one ping per install, not one
    // per checkout.
    crate::ping::start(usage_ping);
    tokio::task::spawn_blocking(|| {
        if let Err(e) = crate::voice::upgrade(voice()) {
            tracing::warn!("replacing the old voice model failed: {e:#}");
        }
    });
    let router = router(host.clone());
    // The host serves no pty, but it serves the page that opens them.
    let task = crate::serving::spawn("the host", listener, router);
    tracing::info!(port = bound, "the host is serving the page");
    let sessions = tokio::spawn(host.sessions.clone().run());
    let relay = tokio::spawn(host.relay.clone().run());
    Ok(Serving {
        host,
        task,
        sessions,
        relay,
    })
}

pub fn router(host: Arc<Host>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/app.js", get(asset_js))
        .route("/app.css", get(asset_css))
        .route("/js/:file", get(module))
        .route("/vendor/:file", get(vendor))
        .route("/vendor/fonts/:file", get(font))
        .route("/api/host/checkouts", get(checkouts))
        .route("/api/host/checkout", post(add_checkout))
        .route("/api/host/checkout/close", post(close_checkout))
        .route("/api/host/checkout/reopen", post(reopen_checkout))
        .route("/api/host/checkout/order", post(order_checkouts))
        .route("/api/host/checkout/label", post(label_checkout))
        .route("/api/host/checkout/pick-icon", post(pick_icon))
        .route("/api/host/icon/:key", get(icon))
        .route("/ws/host", get(host_socket))
        .route("/api/host/open", post(open_link))
        .route("/api/host/project", post(open_project))
        .route("/api/host/recent", get(recent))
        .route("/api/host/phone", post(phone))
        .route("/api/host/relay", get(get_relay))
        .route("/api/host/relay/pair", post(pair_phone))
        .route("/api/host/relay/unpair", post(unpair_phone))
        .route("/api/host/desk", post(desk))
        .route(
            "/api/host/usage-ping",
            get(get_usage_ping).post(post_usage_ping),
        )
        .route("/api/host/voice", get(get_voice).post(post_voice))
        .route("/api/host/voice/remove", post(remove_voice_model))
        .route("/api/host/voice/start", post(start_recording))
        .route("/api/host/voice/stop", post(stop_recording))
        .route("/api/host/voice/ack", post(ack_recording))
        .route("/api/host/pick", post(pick))
        .route("/api/host/validate", post(validate))
        .route("/api/host/git-init", post(git_init))
        .route("/api/host/detect", post(detect))
        .route("/launch-update", get(launch_update_page))
        .route("/api/host/launch-update", post(answer_launch_update))
        .route("/api/window/restart-into", post(window_restart_into))
        .route("/api/window/resize/:edge", post(window_resize))
        .route("/api/window/:cmd", post(window_cmd))
        .layer(axum::middleware::from_fn_with_state(host.clone(), guard))
        .with_state(host)
}

// --- the page ---------------------------------------------------------------

const INDEX: &str = include_str!("../../../web/index.html");
const APP_JS: &str = include_str!("../../../web/app.js");
const APP_CSS: &str = include_str!("../../../web/app.css");

/// The substitutions every served page gets.
///
/// The token is embedded rather than fetched, so it never exists as a value
/// another origin could ask for. The checkout list rides along for the same
/// reason: the page's first call already has to name a checkout, and a fetch to
/// find out which would need a credential the page does not have yet.
fn page(host: &Arc<Host>, template: &str) -> String {
    let checkouts = serde_json::to_string(&host.checkouts()).unwrap_or_else(|_| "[]".into());
    template
        .replace("__ORCH_TOKEN__", &host.token)
        .replace("__ORCH_CHROME__", host.chrome.as_str())
        // Whether the opacity control has anything behind it. A slider that
        // silently does nothing is worse than one that says why it cannot.
        .replace(
            "__ORCH_SEE_THROUGH__",
            if host.see_through { "yes" } else { "no" },
        )
        .replace("__ORCH_CHECKOUTS__", &checkouts)
        // ⌘ on a Mac, Ctrl elsewhere. Told rather than sniffed — the host knows at
        // compile time, and `navigator.platform` is both deprecated and a lie
        // under a webview.
        .replace(
            "__ORCH_PLATFORM__",
            if cfg!(target_os = "macos") {
                "mac"
            } else {
                "other"
            },
        )
}

async fn index(State(host): State<Arc<Host>>) -> Response {
    (
        [(header::CACHE_CONTROL, "no-store, must-revalidate")],
        Html(page(&host, INDEX)),
    )
        .into_response()
}

/// Serve a static asset with its real type and no caching.
///
/// `no-store` matters more than it looks: the SPA is baked into the binary with
/// `include_str!`, so a cached bundle silently shadows a rebuilt host and you
/// debug code that is not running. Found exactly that way.
fn asset(content_type: &'static str, body: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-store, must-revalidate"),
        ],
        body,
    )
        .into_response()
}

async fn asset_js() -> Response {
    asset("text/javascript; charset=utf-8", APP_JS)
}

async fn asset_css() -> Response {
    asset("text/css; charset=utf-8", APP_CSS)
}

/// The SPA's own ES modules.
///
/// A flat, known set exactly like [`vendor`]: no traversal, and the compiled-in
/// file is the only thing servable. The content type must be a JavaScript one or a
/// `type="module"` script fetches it and then refuses to run it.
///
/// **Each new module needs a line here and a rebuild**, which is why the modules
/// track features rather than being cut finer.
async fn module(UrlPath(file): UrlPath<String>) -> Response {
    if file.contains('/') || file.contains("..") {
        return (StatusCode::BAD_REQUEST, "bad asset").into_response();
    }
    let body = match file.as_str() {
        "core.js" => include_str!("../../../web/js/core.js"),
        "row.js" => include_str!("../../../web/js/row.js"),
        "badge-art.js" => include_str!("../../../web/js/badge-art.js"),
        "badges.js" => include_str!("../../../web/js/badges.js"),
        "zoom.js" => include_str!("../../../web/js/zoom.js"),
        "palette.js" => include_str!("../../../web/js/palette.js"),
        "term.js" => include_str!("../../../web/js/term.js"),
        "pathlink.js" => include_str!("../../../web/js/pathlink.js"),
        "rail.js" => include_str!("../../../web/js/rail.js"),
        "checkouts.js" => include_str!("../../../web/js/checkouts.js"),
        "diff.js" => include_str!("../../../web/js/diff.js"),
        "tree.js" => include_str!("../../../web/js/tree.js"),
        "revert.js" => include_str!("../../../web/js/revert.js"),
        "source.js" => include_str!("../../../web/js/source.js"),
        "find.js" => include_str!("../../../web/js/find.js"),
        "seek.js" => include_str!("../../../web/js/seek.js"),
        "viewer.js" => include_str!("../../../web/js/viewer.js"),
        "markdown.js" => include_str!("../../../web/js/markdown.js"),
        "fileview.js" => include_str!("../../../web/js/fileview.js"),
        "split.js" => include_str!("../../../web/js/split.js"),
        "review.js" => include_str!("../../../web/js/review.js"),
        "said.js" => include_str!("../../../web/js/said.js"),
        "refine.js" => include_str!("../../../web/js/refine.js"),
        "automations.js" => include_str!("../../../web/js/automations.js"),
        "prtab.js" => include_str!("../../../web/js/prtab.js"),
        "chart.js" => include_str!("../../../web/js/chart.js"),
        "picture.js" => include_str!("../../../web/js/picture.js"),
        "startbox.js" => include_str!("../../../web/js/startbox.js"),
        "notes.js" => include_str!("../../../web/js/notes.js"),
        "phone.js" => include_str!("../../../web/js/phone.js"),
        "voice.js" => include_str!("../../../web/js/voice.js"),
        "editor.js" => include_str!("../../../web/js/editor.js"),
        "editkeys.js" => include_str!("../../../web/js/editkeys.js"),
        "merge.js" => include_str!("../../../web/js/merge.js"),
        "queue.js" => include_str!("../../../web/js/queue.js"),
        "settings.js" => include_str!("../../../web/js/settings.js"),
        "open.js" => include_str!("../../../web/js/open.js"),
        "theme.js" => include_str!("../../../web/js/theme.js"),
        "drawer.js" => include_str!("../../../web/js/drawer.js"),
        _ => return (StatusCode::NOT_FOUND, "no such module").into_response(),
    };
    asset("text/javascript; charset=utf-8", body)
}

/// xterm's own dist files, copied in at build time.
async fn vendor(UrlPath(file): UrlPath<String>) -> Response {
    // No path traversal: only a flat, known set of filenames is served.
    if file.contains('/') || file.contains("..") {
        return (StatusCode::BAD_REQUEST, "bad asset").into_response();
    }
    let body = match file.as_str() {
        "xterm.js" => include_str!("../../../web/vendor/xterm.js"),
        "xterm.css" => include_str!("../../../web/vendor/xterm.css"),
        "addon-fit.js" => include_str!("../../../web/vendor/addon-fit.js"),
        "addon-webgl.js" => include_str!("../../../web/vendor/addon-webgl.js"),
        "addon-unicode-graphemes.js" => {
            include_str!("../../../web/vendor/addon-unicode-graphemes.js")
        }
        // All Prism grammars, dependency-ordered, for diff/open-question
        // highlighting. Vendored whole rather than fetched: the host owns its
        // assets and must work offline, wherever the repo lives.
        "prism.min.js" => include_str!("../../../web/vendor/prism.min.js"),
        _ => return (StatusCode::NOT_FOUND, "no such asset").into_response(),
    };
    let ct = if file.ends_with(".css") {
        "text/css; charset=utf-8"
    } else {
        "text/javascript; charset=utf-8"
    };
    asset(ct, body)
}

/// Webfonts, baked in like everything else.
///
/// A desktop app that reaches out to fonts.googleapis.com on every launch is one
/// flaky DNS lookup away from rendering in Times New Roman, and it tells a third
/// party when you start work. These are bytes, not text, so they cannot go through
/// [`asset`].
async fn font(UrlPath(file): UrlPath<String>) -> Response {
    if file.contains('/') || file.contains("..") {
        return (StatusCode::BAD_REQUEST, "bad asset").into_response();
    }
    // Plex Sans, Inter, Martian Mono and Geist ship as variable fonts, so one file covers
    // every weight the UI asks for. Plex Mono is still static per weight.
    let body: &'static [u8] = match file.as_str() {
        "plex-sans.woff2" => include_bytes!("../../../web/vendor/fonts/plex-sans.woff2"),
        "plex-mono-400.woff2" => include_bytes!("../../../web/vendor/fonts/plex-mono-400.woff2"),
        "plex-mono-500.woff2" => include_bytes!("../../../web/vendor/fonts/plex-mono-500.woff2"),
        "plex-mono-600.woff2" => include_bytes!("../../../web/vendor/fonts/plex-mono-600.woff2"),
        "martian-mono.woff2" => include_bytes!("../../../web/vendor/fonts/martian-mono.woff2"),
        "inter.woff2" => include_bytes!("../../../web/vendor/fonts/inter.woff2"),
        // The product's name in the titlebar, and nothing else.
        "geist.woff2" => include_bytes!("../../../web/vendor/fonts/geist.woff2"),
        // Diffs only, and only the one weight they use.
        "jetbrains-mono-400.woff2" => {
            include_bytes!("../../../web/vendor/fonts/jetbrains-mono-400.woff2")
        }
        _ => return (StatusCode::NOT_FOUND, "no such asset").into_response(),
    };
    (
        [
            (header::CONTENT_TYPE, "font/woff2"),
            // Immutable, unlike the SPA: these never change without a rebuild that
            // also changes the filename set.
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        body,
    )
        .into_response()
}

// --- the checkout list ------------------------------------------------------

async fn checkouts(State(host): State<Arc<Host>>) -> Json<serde_json::Value> {
    Json(json!({ "checkouts": host.checkouts() }))
}

/// The checkout list, pushed whenever it changes.
///
/// **The page cannot learn this any other way.** Its substituted copy is a
/// snapshot of the moment it was served, and a restarted daemon mints a new token
/// — so a page that kept the old one would be refused by the very checkout it is
/// drawing. Reloading would work and would take every terminal down with it.
///
/// Token in the query rather than a header, because a browser cannot set headers
/// on a websocket. Same rule as the daemon's own sockets.
async fn host_socket(
    State(host): State<Arc<Host>>,
    axum::extract::Query(q): axum::extract::Query<WsQuery>,
    ws: axum::extract::WebSocketUpgrade,
) -> Response {
    if q.token != host.token {
        tracing::warn!("refused: the host socket was dialled without the host token");
        return (StatusCode::UNAUTHORIZED, "bad token").into_response();
    }
    ws.on_upgrade(move |socket| host_socket_loop(host, socket))
}

#[derive(serde::Deserialize)]
struct WsQuery {
    token: String,
}

/// A folder to open as a project, from `orch open` in some shell.
///
/// Only a folder that exists, resolved here, where every other path meets the
/// checkouts it is compared with. Whether it can open is the review's question.
async fn open_project(State(host): State<Arc<Host>>, Json(body): Json<CheckoutPath>) -> Response {
    let path = PathBuf::from(&body.path);
    let found = orchd::proc::run_blocking("resolving a project", move || {
        std::fs::canonicalize(&path).ok().filter(|p| p.is_dir())
    })
    .await;
    match found {
        Ok(Some(path)) => {
            host.open_project(path.to_string_lossy().into_owned());
            Json(json!({ "ok": true })).into_response()
        }
        Ok(None) => refusal(&format!("{} is not a folder", body.path)),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

/// A deep link, handed over by the second launch that received it (`link`).
async fn open_link(State(host): State<Arc<Host>>, Json(body): Json<serde_json::Value>) -> Response {
    let url = body
        .get("url")
        .and_then(|u| u.as_str())
        .unwrap_or("")
        .to_string();
    match orchd::proc::run_blocking("resolving a link", move || crate::link::resolve(&url)).await {
        Ok(Ok(file)) => {
            host.open_link(file);
            Json(json!({ "ok": true })).into_response()
        }
        Ok(Err(e)) | Err(e) => refusal(&format!("{e:#}")),
    }
}

async fn host_socket_loop(host: Arc<Host>, mut socket: axum::extract::ws::WebSocket) {
    use axum::extract::ws::Message;
    let mut sub = host.changes.subscribe();
    let mut links = host.links.subscribe();
    let mut projects = host.projects.subscribe();
    // A page request is one JSON frame, a link to open or a folder to open.
    async fn send_json(socket: &mut axum::extract::ws::WebSocket, v: serde_json::Value) -> bool {
        socket.send(Message::Text(v.to_string())).await.is_ok()
    }
    async fn send(socket: &mut axum::extract::ws::WebSocket, list: Vec<Checkout>) -> bool {
        let Ok(text) = serde_json::to_string(&json!({ "checkouts": list })) else {
            // Unserialisable is not the socket's fault; keep it open.
            return true;
        };
        socket.send(Message::Text(text)).await.is_ok()
    }
    // The current list first, so a page that connected after a change is correct
    // without waiting for the next one.
    if !send(&mut socket, host.checkouts()).await {
        return;
    }
    // After the list, so the page knows the checkout the file is in.
    let held = locked(&host.pending_link).take();
    if let Some(file) = held {
        if !send_json(&mut socket, json!({ "open": file })).await {
            return;
        }
        tracing::info!(path = %file.path, "a held link went to the page");
    }
    let held = locked(&host.pending_project).take();
    if let Some(path) = held {
        if !send_json(&mut socket, json!({ "project": path })).await {
            return;
        }
    }
    loop {
        tokio::select! {
            path = projects.recv() => match path {
                Ok(path) => if !send_json(&mut socket, json!({ "project": path })).await { break },
                // A request, like a link: a missed one is not repaired by a later one.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => break,
            },
            file = links.recv() => match file {
                Ok(file) => if !send_json(&mut socket, json!({ "open": file })).await { break },
                // A link is a click, not state: a missed one is not repaired by a
                // later one, and a page this far behind is not being looked at.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => break,
            },
            msg = sub.recv() => match msg {
                Ok(list) => if !send(&mut socket, list).await { break },
                // The list is whole state, so a dropped message costs freshness
                // and the current one repairs it.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    if !send(&mut socket, host.checkouts()).await {
                        break;
                    }
                }
                Err(_) => break,
            },
            incoming = socket.recv() => match incoming {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                _ => {}
            },
        }
    }
}

/// The order the rail was dragged into.
#[derive(serde::Deserialize)]
struct CheckoutOrder {
    paths: Vec<String>,
}

#[derive(serde::Deserialize)]
struct CheckoutLabel {
    path: String,
    #[serde(flatten)]
    change: LabelChange,
}

/// Rename a checkout, recolour it or change its icon ([`Host::label_checkout`]).
async fn label_checkout(
    State(host): State<Arc<Host>>,
    Json(body): Json<CheckoutLabel>,
) -> Response {
    let done = orchd::proc::run_blocking("labelling a checkout", move || {
        host.label_checkout(&body.path, &body.change)
    })
    .await;
    match done {
        Ok(Ok(())) => Json(json!({ "ok": true })).into_response(),
        Ok(Err(e)) | Err(e) => refusal(&format!("{e:#}")),
    }
}

/// A checkout's badge image, by the key [`name_the_set`] put in its URL.
///
/// **Only the image the host found or was given**, never a path from the request:
/// GETs pass [`guard`] without the token, so a route that read a named file would
/// read any file. Cached for good, because the URL carries the file's mtime.
/// `nosniff` and a closed CSP, so an SVG opened on its own runs nothing.
async fn icon(State(host): State<Arc<Host>>, UrlPath(key): UrlPath<String>) -> Response {
    let Some(file) = host.image_for(&key) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(kind) = image_type(&file) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match orchd::proc::run_blocking("reading a project icon", move || std::fs::read(&file)).await {
        Ok(Ok(bytes)) => (
            [
                (header::CONTENT_TYPE, kind),
                (
                    header::CACHE_CONTROL,
                    "private, max-age=31536000, immutable",
                ),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; style-src 'unsafe-inline'",
                ),
            ],
            bytes,
        )
            .into_response(),
        Ok(Err(_)) | Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Raise the native file dialog for a checkout's badge image, starting in the
/// checkout. Answers the picked path or `null`; the page stores it through the
/// label route, the way the folder dialog's answer goes through `add`.
async fn pick_icon(State(host): State<Arc<Host>>, Json(body): Json<CheckoutPath>) -> Response {
    let Some(control) = host.window() else {
        return refusal("no native window attached");
    };
    let start = PathBuf::from(body.path);
    let picked =
        orchd::proc::run_blocking("the image dialog", move || control.pick_image(&start)).await;
    match picked {
        Ok(Some(path)) => Json(json!({ "path": path.to_string_lossy() })).into_response(),
        Ok(None) => Json(json!({ "path": serde_json::Value::Null })).into_response(),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

async fn order_checkouts(
    State(host): State<Arc<Host>>,
    Json(body): Json<CheckoutOrder>,
) -> Response {
    let order: Vec<PathBuf> = body.paths.into_iter().map(PathBuf::from).collect();
    host.order_checkouts(&order);
    Json(json!({ "ok": true })).into_response()
}

/// The checkouts opened before, newest first, minus the ones already open.
///
/// **The same list the first-run page offers**, because it is the same question —
/// which checkout do you want — asked from the other side of having one. Filtered
/// here rather than in the page: a row you cannot act on is a row that reads as
/// broken when it refuses.
async fn recent(State(host): State<Arc<Host>>) -> Json<serde_json::Value> {
    let open: Vec<String> = host.checkouts().into_iter().map(|c| c.path).collect();
    let recent: Vec<_> = crate::firstrun::recent_projects()
        .into_iter()
        .filter(|r| !open.contains(&r.path))
        .collect();
    Json(json!({ "recent": recent }))
}

#[derive(serde::Deserialize)]
struct PhoneRequest {
    method: String,
    #[serde(default)]
    params: serde_json::Value,
}

/// What a phone asks over the relay, asked here: the same call with no relay under it.
async fn phone(State(host): State<Arc<Host>>, Json(body): Json<PhoneRequest>) -> Response {
    match crate::phone::call(&host.sessions, &body.method, body.params).await {
        Ok(answer) => Json(answer).into_response(),
        Err(why) => refusal(&why),
    }
}

/// The pairing with a relay, for the settings.
async fn get_relay(State(host): State<Arc<Host>>) -> Response {
    match host.relay.view() {
        Ok(view) => Json(view).into_response(),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

#[derive(serde::Deserialize)]
struct PairPhone {
    url: String,
    /// For a phone, where this desktop has a shorter way to the same relay.
    public_url: Option<String>,
}

async fn pair_phone(State(host): State<Arc<Host>>, Json(body): Json<PairPhone>) -> Response {
    match host.relay.pair(&body.url, body.public_url.as_deref()) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

#[derive(serde::Deserialize)]
struct AtDesk {
    here: bool,
}

/// The page says whether somebody is at it, which holds back a phone's notifications.
async fn desk(State(host): State<Arc<Host>>, Json(body): Json<AtDesk>) -> Response {
    host.relay.desk(body.here);
    Json(json!({ "ok": true })).into_response()
}

/// Also the Cancel of a code on the screen.
async fn unpair_phone(State(host): State<Arc<Host>>) -> Response {
    match host.relay.unpair().await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

/// Whether the daily usage ping is on, for the checkbox in Settings.
async fn get_usage_ping() -> Response {
    match orchd::proc::run_blocking("reading the host file", usage_ping).await {
        Ok(on) => Json(json!({ "on": on })).into_response(),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

/// The checkbox's answer.
#[derive(serde::Deserialize)]
struct UsagePing {
    on: bool,
}

/// Turn the daily usage ping on or off, from the checkbox in Settings.
async fn post_usage_ping(Json(body): Json<UsagePing>) -> Response {
    match orchd::proc::run_blocking("writing the host file", move || set_usage_ping(body.on)).await
    {
        Ok(Ok(())) => Json(json!({ "ok": true, "on": body.on })).into_response(),
        Ok(Err(e)) | Err(e) => refusal(&format!("{e:#}")),
    }
}

/// The record button's setting and its models, for the Voice tab and the button.
///
/// `window` because a browser tab has no mic the host can open: the capture runs
/// in the app's process, so the button is only drawn where that process is.
async fn get_voice(State(host): State<Arc<Host>>) -> Response {
    let window = host.window().is_some();
    let read = orchd::proc::run_blocking("reading the voice state", || {
        let dir = crate::voice::recordings_dir().ok();
        // In here, not on the worker: a start holds this lock while macOS asks
        // for the mic, which can take as long as the person takes to answer.
        let recording = crate::voice::current();
        (voice(), crate::voice::status(), dir, recording)
    })
    .await;
    match read {
        Ok((on, model, recordings, recording)) => Json(json!({
            "supported": crate::voice::supported(),
            "on": on,
            "window": window,
            "model": model,
            "recordings": recordings,
            "recording": recording,
        }))
        .into_response(),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

/// Turn the record button on, which starts the model download, or off, which
/// stops one in flight and deletes nothing.
#[derive(serde::Deserialize)]
struct VoiceSwitch {
    on: bool,
}

async fn post_voice(Json(body): Json<VoiceSwitch>) -> Response {
    let on = body.on;
    if on && !crate::voice::supported() {
        return refusal("voice needs a Mac with Apple Silicon");
    }
    let write = orchd::proc::run_blocking("writing the host file", move || {
        set_voice(on)?;
        if on {
            crate::voice::fetch()
        } else {
            crate::voice::cancel();
            Ok(())
        }
    })
    .await;
    match write {
        Ok(Ok(())) => Json(json!({ "ok": true, "on": on })).into_response(),
        Ok(Err(e)) | Err(e) => refusal(&format!("{e:#}")),
    }
}

/// The Voice tab's "remove model": the 2.5 GB back, the setting left as it is.
async fn remove_voice_model() -> Response {
    match orchd::proc::run_blocking("removing the voice model", crate::voice::remove).await {
        Ok(Ok(())) => Json(json!({ "ok": true })).into_response(),
        Ok(Err(e)) | Err(e) => refusal(&format!("{e:#}")),
    }
}

/// Which session a recording is for.
#[derive(serde::Deserialize)]
struct RecordFor {
    checkout: String,
    session: String,
}

/// The record button: start the app's capture for one session.
///
/// Refused where there is no native window, which is a browser tab or `--host`:
/// the capture runs in the app's process, and there is none to run it in.
async fn start_recording(State(host): State<Arc<Host>>, Json(body): Json<RecordFor>) -> Response {
    let Some(control) = host.window() else {
        return refusal("no native window attached");
    };
    let started = orchd::proc::run_blocking("starting a recording", move || {
        if !voice() {
            anyhow::bail!("voice is off in Settings");
        }
        let models = crate::voice::dir()?;
        crate::voice::begin(&models, body.checkout, body.session, |dir| {
            control.voice_start(dir)
        })?;
        Ok(crate::voice::current())
    })
    .await;
    match started {
        Ok(Ok(recording)) => Json(json!({ "recording": recording })).into_response(),
        Ok(Err(e)) | Err(e) => refusal(&format!("{e:#}")),
    }
}

/// Stop: close the capture, then transcribe in the background.
async fn stop_recording(State(host): State<Arc<Host>>) -> Response {
    let Some(control) = host.window() else {
        return refusal("no native window attached");
    };
    let stopped = orchd::proc::run_blocking("stopping a recording", move || {
        crate::voice::end(|| control.voice_stop(), orchd::update::orch_binary())?;
        anyhow::Ok(crate::voice::current())
    })
    .await;
    match stopped {
        Ok(Ok(recording)) => Json(json!({ "recording": recording })).into_response(),
        Ok(Err(e)) | Err(e) => refusal(&format!("{e:#}")),
    }
}

/// The page has put the transcript in the prompt, or shown why there is none.
async fn ack_recording() -> Response {
    match orchd::proc::run_blocking("acking a recording", crate::voice::ack).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

/// Raise the native folder dialog, for the checkout the recents do not list.
///
/// A `POST` because it opens a window, not because it changes anything — and it
/// carries the token like every other mutating route for the same reason.
/// Blocking, on its own thread: the dialog answers when a person answers it.
async fn pick(State(host): State<Arc<Host>>) -> Response {
    let control = host.window();
    let Some(control) = control else {
        // A browser tab, where the page's own text box is the way in. Not an
        // error, and the same sentence every other window route refuses with.
        return refusal("no native window attached");
    };
    let picked =
        orchd::proc::run_blocking("the folder dialog", move || control.pick_folder()).await;
    match picked {
        Ok(Some(path)) => Json(json!({ "path": path.to_string_lossy() })).into_response(),
        // A cancelled dialog is an answer, not a failure.
        Ok(None) => Json(json!({ "path": serde_json::Value::Null })).into_response(),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

/// Is this folder a checkout the host could open? The open screen asks per
/// keystroke, so it stays the cheap half: a `canonicalize` and a `.git` test, and
/// the same again for a folder without git. Off the runtime all the same.
async fn validate(Json(body): Json<CheckoutPath>) -> Response {
    let path = PathBuf::from(&body.path);
    let answer = orchd::proc::run_blocking("validating a checkout", move || {
        match crate::firstrun::validate(&path) {
            Ok(info) => {
                Ok(json!({ "ok": true, "git": true, "name": info.name, "path": info.path }))
            }
            // A folder that only lacks git is a question, not a refusal: the page
            // asks whether to make it a git project (`git_init`).
            Err(message) => match crate::firstrun::plain_folder(&path) {
                Some(path) => Ok(json!({
                    "ok": true, "git": false, "name": crate::firstrun::name_of(&path),
                    "path": path.to_string_lossy(),
                })),
                None => Err(message),
            },
        }
    })
    .await;
    match answer {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(message)) => refusal(&message),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

/// Make a plain folder a git project, so it can open ([`crate::firstrun::git_init`]).
async fn git_init(Json(body): Json<CheckoutPath>) -> Response {
    let path = PathBuf::from(&body.path);
    match orchd::proc::run_blocking("making a git project", move || {
        crate::firstrun::git_init(&path)
    })
    .await
    {
        Ok(Ok(path)) => Json(json!({ "ok": true, "path": path.to_string_lossy() })).into_response(),
        Ok(Err(message)) => refusal(&message),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

/// What the review screen shows: the base branch, the GitHub repo, the environment
/// tool and the processes this checkout declares.
///
/// **Several git runs**, so off the runtime worker like every other git call — this
/// runtime is serving every open checkout's page while it answers.
async fn detect(Json(body): Json<CheckoutPath>) -> Response {
    let path = PathBuf::from(&body.path);
    match orchd::proc::run_blocking("detecting a checkout", move || {
        crate::firstrun::detect(&path)
    })
    .await
    {
        Ok(found) => Json(found).into_response(),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

/// The one body every checkout command takes: which checkout.
#[derive(serde::Deserialize)]
struct CheckoutPath {
    path: String,
    /// `add` only: the answer to the resume question, absent until it is asked.
    #[serde(default)]
    resume: Option<bool>,
    /// `add` only: what the review screen answered, when it was shown. Absent is
    /// "open it as it stands", which is every add that skipped the review.
    #[serde(default)]
    settings: Option<crate::firstrun::Overrides>,
}

/// Open a checkout, on a blocking thread.
///
/// **`spawn_blocking`, because a launch waits for a `ready` line** and that wait is
/// a network `git fetch` away from slow — 1.3 s measured on a real repo. Blocking a
/// tokio worker for that long is what makes every *other* checkout's page go quiet
/// while one of them starts.
async fn add_checkout(State(host): State<Arc<Host>>, Json(body): Json<CheckoutPath>) -> Response {
    let path = PathBuf::from(&body.path);
    let resume = body.resume;
    let settings = body.settings;
    let added = orchd::proc::run_blocking("adding a checkout", move || {
        host.add_checkout(&path, resume, settings.as_ref())
    })
    .await;
    match added {
        Ok(Ok(added)) => Json(json!({ "ok": true, "result": added })).into_response(),
        Ok(Err(message)) => refusal(&message),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

async fn close_checkout(State(host): State<Arc<Host>>, Json(body): Json<CheckoutPath>) -> Response {
    let path = PathBuf::from(&body.path);
    // Blocking too: a stop waits out the child's own graceful shutdown, which is
    // the only thing that reaches its sessions.
    match orchd::proc::run_blocking("closing a checkout", move || host.close_checkout(&path)).await
    {
        Ok(stopped) => Json(json!({ "ok": true, "stopped": stopped })).into_response(),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

async fn reopen_checkout(
    State(host): State<Arc<Host>>,
    Json(body): Json<CheckoutPath>,
) -> Response {
    let path = PathBuf::from(&body.path);
    let opened =
        orchd::proc::run_blocking("reopening a checkout", move || host.reopen_checkout(&path))
            .await;
    match opened {
        Ok(Ok(())) => Json(json!({ "ok": true })).into_response(),
        Ok(Err(message)) => refusal(&message),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

// --- the window -------------------------------------------------------------

/// Drive the window the page is displayed in.
///
/// A mutating route, so it carries the token like every other one — which is the
/// point of doing this over HTTP instead of Tauri's IPC: the page's origin is a
/// localhost URL on a port chosen at bind time, and granting IPC to
/// `http://127.0.0.1:*` would hand window control to anything else that managed to
/// get itself loaded there.
async fn window_cmd(State(host): State<Arc<Host>>, UrlPath(cmd): UrlPath<String>) -> Response {
    match window::parse_cmd(&cmd) {
        Some(parsed) => dispatch(&host, parsed).await,
        None => refusal(&format!("no such window command: {cmd}")),
    }
}

/// Resize takes an edge, so it gets its own route rather than bending the command
/// enum into something that serialises from a single word.
async fn window_resize(State(host): State<Arc<Host>>, UrlPath(edge): UrlPath<String>) -> Response {
    match window::parse_resize_edge(&edge) {
        Some(parsed) => dispatch(&host, orchd::window::WindowCmd::StartResize(parsed)).await,
        None => refusal(&format!("no such resize edge: {edge}")),
    }
}

/// The update offered at launch, or the board if nothing is on offer any more.
async fn launch_update_page(State(host): State<Arc<Host>>) -> Response {
    let html = locked(&host.launch_update).as_ref().map(|p| {
        let o = &p.offer;
        crate::launch_update::page(&host.token, &o.current, &o.latest, &o.command)
    });
    match html {
        Some(html) => (
            [(header::CACHE_CONTROL, "no-store, must-revalidate")],
            Html(html),
        )
            .into_response(),
        None => axum::response::Redirect::to("/").into_response(),
    }
}

#[derive(serde::Deserialize)]
struct LaunchAnswer {
    install: bool,
}

/// The launch page's answer: install and restart, or carry on starting.
///
/// The install runs inside the request, so the page's button waits on the real
/// outcome. A failure leaves the offer in place, for a retry or a "continue".
async fn answer_launch_update(
    State(host): State<Arc<Host>>,
    Json(body): Json<LaunchAnswer>,
) -> Response {
    use crate::launch_update::Answer;
    let send = |answer: Answer| match locked(&host.launch_update).take() {
        Some(pending) => {
            let _ = pending.answer.send(answer);
            Json(json!({ "ok": true })).into_response()
        }
        None => refusal("nothing is on offer"),
    };
    if !body.install {
        return send(Answer::Later);
    }
    let offer = {
        let mut slot = locked(&host.launch_update);
        match slot.as_mut() {
            None => return refusal("nothing is on offer"),
            Some(p) if p.installing => return refusal("the update is already installing"),
            Some(p) => {
                p.installing = true;
                p.offer.clone()
            }
        }
    };
    let installed = orchd::proc::run_blocking("installing the release at launch", move || {
        orchd::update::install_launch_offer(&offer)
    })
    .await
    .unwrap_or_else(|e| Err(format!("{e:#}")));
    match installed {
        Ok(()) => send(Answer::Restart),
        Err(failure) => {
            if let Some(p) = locked(&host.launch_update).as_mut() {
                p.installing = false;
            }
            refusal(&failure)
        }
    }
}

/// The installed app a restart should come back as.
#[derive(serde::Deserialize)]
struct RestartInto {
    exe: String,
}

/// Restart into the app an upgrade from a build in a checkout installed.
///
/// The page hands the path over, so this is where it is checked: a route that
/// runs whatever it is given is a route that runs anything.
/// `update::is_installed_app` is the whole of that check, off the runtime
/// because it stats the file.
async fn window_restart_into(
    State(host): State<Arc<Host>>,
    Json(body): Json<RestartInto>,
) -> Response {
    let exe = PathBuf::from(body.exe);
    let probe = exe.clone();
    let ok = tokio::task::spawn_blocking(move || orchd::update::is_installed_app(&probe))
        .await
        .unwrap_or(false);
    if !ok {
        return refusal(&format!("not an installed app: {}", exe.display()));
    }
    dispatch(&host, orchd::window::WindowCmd::RestartInto(exe)).await
}

/// The same shape `api::ApiError` produces, so the SPA's `call` reads a refusal
/// here exactly as it reads one from a daemon.
fn refusal(message: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": message }))).into_response()
}

async fn dispatch(host: &Arc<Host>, cmd: orchd::window::WindowCmd) -> Response {
    let control = host.window();
    let Some(control) = control else {
        // Running in a browser tab. The tab has its own chrome; this is not an
        // error worth a toast, but it is not a success either.
        return refusal("no native window attached");
    };
    match control.dispatch(cmd) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => refusal(&format!("{e:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The band palette is written three times, and all three must agree: the
    /// colours in `app.css`, the names `badges.js` gives them, and [`BANDS`], the
    /// most a picked band may be. A colour added to one and not the others is a
    /// badge with no colour, or a colour nobody can pick.
    #[test]
    fn the_band_palette_is_the_same_size_everywhere() {
        const CSS: &str = include_str!("../../../web/app.css");
        const BADGES: &str = include_str!("../../../web/js/badges.js");
        for n in 1..=BANDS {
            assert!(
                CSS.contains(&format!("--co-{n}:")),
                "app.css has no --co-{n}"
            );
        }
        assert!(
            !CSS.contains(&format!("--co-{}:", BANDS + 1)),
            "app.css has a band past BANDS"
        );
        let names = BADGES
            .split_once("export const BAND_NAMES = [")
            .and_then(|(_, rest)| rest.split_once(']'))
            .map(|(list, _)| list.split(',').count())
            .expect("badges.js names its bands");
        assert_eq!(
            names,
            usize::from(BANDS),
            "badges.js names a different count"
        );
    }

    /// The board's landing starts from the splash's last frame, so it draws the very
    /// name the splash draws. The splash includes `web/wordmark.svg` directly; the page
    /// cannot include a file, so it carries a copy, and this is what keeps the copy
    /// honest — a regenerated wordmark that reached only one of them would be a jump
    /// on the first frame of every launch.
    #[test]
    fn the_landing_draws_the_splash_wordmark() {
        let wordmark = include_str!("../../../web/wordmark.svg").trim();
        assert!(
            INDEX.contains(wordmark),
            "web/index.html's #landing must paste web/wordmark.svg exactly"
        );
    }

    /// The Linux half of a deep link, over a real socket: a second launch hands
    /// its URL to the running host, which holds it for the page that has not
    /// connected yet. And only on the host's own token.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_launch_hands_its_link_to_the_running_host() {
        let serving = serve("the-token".into(), 0, orchd::window::Chrome::None)
            .await
            .unwrap();
        let port = serving.host.port;
        let dir = orchd::testutil::scratch("link");
        let file = dir.join("a file.rs");
        std::fs::write(&file, "fn main() {}\n").unwrap();
        let url = format!(
            "orchestrator://open?file={}&line=7",
            file.display().to_string().replace(' ', "%20")
        );

        let wrong = url.clone();
        let refused =
            tokio::task::spawn_blocking(move || crate::link::send(port, "not-it", &wrong))
                .await
                .unwrap();
        assert!(refused.is_err(), "a link on the wrong token is refused");
        assert!(locked(&serving.host.pending_link).is_none());

        tokio::task::spawn_blocking(move || crate::link::send(port, "the-token", &url))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            locked(&serving.host.pending_link).clone(),
            Some(crate::link::OpenFile {
                path: std::fs::canonicalize(&file)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                line: 7,
            }),
            "held for the first page to connect"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `orch open`: a folder reaches the host on its token, resolved, and waits
    /// for the page; a file is not a project.
    #[tokio::test(flavor = "multi_thread")]
    async fn orch_open_hands_a_folder_to_the_running_host() {
        let serving = serve("the-token".into(), 0, orchd::window::Chrome::None)
            .await
            .unwrap();
        let port = serving.host.port;
        let dir = orchd::testutil::scratch("open-project");
        std::fs::write(dir.join("f.txt"), "x").unwrap();
        let post = |path: std::path::PathBuf| {
            tokio::task::spawn_blocking(move || {
                crate::link::post(
                    port,
                    "the-token",
                    "/api/host/project",
                    &json!({ "path": path.to_string_lossy() }),
                )
            })
        };
        assert!(
            post(dir.join("f.txt")).await.unwrap().is_err(),
            "a file is refused"
        );
        post(dir.clone()).await.unwrap().unwrap();
        assert_eq!(
            locked(&serving.host.pending_project).clone(),
            Some(
                std::fs::canonicalize(&dir)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            ),
            "held for the first page to connect"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A name you gave a checkout wins over the folder's, and its colour rides on
    /// the row; with no label the computed name and no band come back.
    #[test]
    fn a_label_names_and_colours_its_checkout() {
        let row = |path: &str| Checkout {
            path: path.into(),
            name: String::new(),
            port: 1,
            token: String::new(),
            live: true,
            repo: None,
            clash: None,
            band: None,
            colour: None,
            icon: None,
            image: None,
            image_file: None,
            icon_file: None,
        };
        let mut set = vec![row("/w/app"), row("/p/app"), row("/x/site")];
        let mut labels = std::collections::BTreeMap::new();
        labels.insert(
            "/x/site".to_string(),
            Label {
                name: Some("marketing".into()),
                band: Some(3),
                ..Label::default()
            },
        );
        name_the_set(&mut set, &labels, &HashMap::new());
        let got: Vec<(&str, Option<u8>)> = set.iter().map(|c| (c.name.as_str(), c.band)).collect();
        assert_eq!(
            got,
            [("w/app", None), ("p/app", None), ("marketing", Some(3))]
        );
    }

    /// The app's page keeps one origin, and does not sit on a child's port.
    ///
    /// Written because a port of 0 is the reasonable-looking answer — the URL is
    /// handed to the webview, so nothing has to predict it — and it silently
    /// empties `localStorage` on every launch. [`PORT`] says the rest. The
    /// collision half reads the child daemon's own default rather than repeating
    /// the number, so moving one of the two fails here instead of on a machine.
    #[test]
    fn the_page_is_served_on_a_fixed_port_of_its_own() {
        assert_ne!(PORT, 0, "an ephemeral port is a new origin every launch");
        let child = orchd::config::Config::parse(&format!(
            r#"{{"main_checkout": {:?}}}"#,
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("a config with only a checkout in it parses")
        .port;
        assert_ne!(
            PORT, child,
            "a child daemon tries {child} first, so the host cannot hold it"
        );
    }

    /// The badge image is the first convention that exists, `.idea/icon` before
    /// the root before `public/`; a picked file wins while it is there, and the
    /// lookup takes over again when it is gone.
    #[test]
    fn a_checkout_finds_its_image_by_convention_and_a_picked_one_wins() {
        let dir = orchd::testutil::scratch("project-image");
        let found = |picked: Option<&Path>| {
            find_image(&dir, picked).map(|i| i.file.strip_prefix(&dir).unwrap().to_path_buf())
        };
        assert_eq!(found(None), None, "nothing there, so the gradient");

        std::fs::create_dir_all(dir.join("public")).unwrap();
        std::fs::write(dir.join("public/favicon.ico"), "ico").unwrap();
        assert_eq!(found(None), Some("public/favicon.ico".into()));
        std::fs::write(dir.join("logo.png"), "png").unwrap();
        assert_eq!(
            found(None),
            Some("logo.png".into()),
            "the root before public/"
        );
        std::fs::create_dir_all(dir.join(".idea")).unwrap();
        std::fs::write(dir.join(".idea/icon.svg"), "<svg/>").unwrap();
        assert_eq!(
            found(None),
            Some(".idea/icon.svg".into()),
            "JetBrains' icon first"
        );

        let picked = dir.join("deep/brand/mark.webp");
        std::fs::create_dir_all(picked.parent().unwrap()).unwrap();
        std::fs::write(&picked, "webp").unwrap();
        assert_eq!(found(Some(&picked)), Some("deep/brand/mark.webp".into()));
        std::fs::remove_file(&picked).unwrap();
        assert_eq!(
            found(Some(&picked)),
            Some(".idea/icon.svg".into()),
            "a picked file that went away falls back to the lookup"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only an image under the size cap counts: a text file named like a logo,
    /// a directory and an oversized file are all passed over.
    #[test]
    fn only_a_small_image_counts_as_a_badge_image() {
        let dir = orchd::testutil::scratch("project-image-refused");
        std::fs::write(dir.join("logo.txt"), "x").unwrap();
        std::fs::create_dir_all(dir.join("icon.png")).unwrap();
        std::fs::write(
            dir.join("favicon.png"),
            vec![0u8; IMAGE_MAX_BYTES as usize + 1],
        )
        .unwrap();
        assert_eq!(find_image(&dir, None), None);
        assert!(image_file(&dir.join("logo.txt")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The row carries the style you picked and a URL for the image that names
    /// no path, and the route serves exactly that file, typed, to nobody once the
    /// checkout is closed.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_icon_route_serves_the_found_image_of_an_open_checkout_only() {
        use tower::ServiceExt;
        let dir = orchd::testutil::scratch("project-icon-route");
        std::fs::write(dir.join("icon.svg"), "<svg/>").unwrap();
        let path = dir.to_string_lossy().into_owned();
        let host = Host::new("t".into(), 7790, orchd::window::Chrome::None);
        locked(&host.labels).insert(
            path.clone(),
            Label {
                icon: Some(IconStyle::Identicon),
                ..Label::default()
            },
        );
        host.refresh_image(&path);
        host.record(Checkout {
            path: path.clone(),
            name: String::new(),
            port: 1,
            token: String::new(),
            live: true,
            repo: None,
            clash: None,
            band: None,
            colour: None,
            icon: None,
            image: None,
            image_file: None,
            icon_file: None,
        });
        let row = host.checkouts().remove(0);
        assert_eq!(row.icon, Some(IconStyle::Identicon));
        let url = row.image.expect("the svg was found");
        assert!(!url.contains(&path), "the URL names no path: {url}");
        assert_eq!(row.image_file.as_deref(), Some("icon.svg"));

        let get = |url: String| {
            let router = router(host.clone());
            async move {
                router
                    .oneshot(
                        Request::get(url)
                            .header("host", "127.0.0.1:7790")
                            .body(axum::body::Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap()
            }
        };
        let served = get(url.clone()).await;
        assert_eq!(served.status(), StatusCode::OK);
        assert_eq!(served.headers()[header::CONTENT_TYPE], "image/svg+xml");
        assert_eq!(
            get("/api/host/icon/0000000000000000".into()).await.status(),
            StatusCode::NOT_FOUND
        );
        locked(&host.checkouts).clear();
        assert_eq!(
            get(url).await.status(),
            StatusCode::NOT_FOUND,
            "closed, so gone"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
