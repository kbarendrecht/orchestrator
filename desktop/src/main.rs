//! Orchestrator as a desktop application.
//!
//! This is a window and a lifecycle, nothing more. The daemon it shows runs in
//! this same process — `orchd::start` binds a loopback port and the webview is
//! pointed at it — so there is no sidecar to supervise, no port to agree on
//! ahead of time, and no second process to leave behind on a crash.
//!
//! Deliberately absent: Tauri commands. The page is served from
//! `http://127.0.0.1:<port>`, which Tauri classifies as a *remote* origin, and
//! opening IPC to it means granting `http://127.0.0.1:*` — every port, any
//! page — the right to close the window. The UI already has an authenticated
//! channel to the daemon, so window control rides on that instead and this
//! crate exposes no IPC surface at all.

// No console window on Windows for a release build.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result};
use orchd::window::{Chrome, ResizeEdge, WindowCmd, WindowControl};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

/// macOS only: the crate has no AppKit anywhere else, and nothing else can abort
/// this way.
#[cfg(target_os = "macos")]
mod appkit_abort;
/// Linux only: GLib is the logging the GTK stack does, and there is no GTK stack
/// anywhere else.
#[cfg(target_os = "linux")]
mod glib_log;
mod launcher;
mod login_path;
#[cfg(target_os = "macos")]
mod voice;

use launcher::{install_desktop_entry, launcher_target, refresh_launcher_entry};
use login_path::adopt_login_path;

/// The daemon, once started. Held so the exit hook can tear it down.
static SERVER: OnceLock<Mutex<Option<orchd_serve::host::Serving>>> = OnceLock::new();

/// Deep links that arrived before the host was up to take them (`link`): the one
/// that launched the app, or a macOS `Opened` during the boot.
static LINKS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Whether the window is showing the board yet.
///
/// **The splash must not be remembered as the window's geometry.**
/// `remember_window` fires on its `Resized`/`Moved` events like any other, and the
/// maximise applied while it opens is one: the restored size would be recorded
/// before anybody touched the window. A splash below the board's minimum once
/// made the next launch reject `window.json` outright.
static BOARD_UP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The async runtime handle, so the first-run page can boot a daemon long after
/// `setup` has returned — the checkout is picked by a person, at their own pace.
static RT: OnceLock<tokio::runtime::Handle> = OnceLock::new();

/// Set by `WindowCmd::Restart`, read once the window is down.
///
/// The replacement is started from the exit path rather than from the command,
/// because the point of a restart here is the *sessions*: they are this process's
/// children and they have to be gone before their successors are spawned, or two
/// `claude` processes share a worktree. `shutdown` is what makes that true.
static RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The build a restart starts in place of this one, set by
/// `WindowCmd::RestartInto`. Empty is the ordinary restart, into this build.
static RESTART_INTO: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

/// Set by the first exit request, so the ones that arrive while the children
/// are stopping do not start a second shutdown.
static EXITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a restart has tried to start its successor, and the wake-up for a Quit that
/// waits for it ([`finish_restart`]).
static SUCCESSOR_TRIED: (std::sync::Mutex<bool>, std::sync::Condvar) =
    (std::sync::Mutex::new(false), std::sync::Condvar::new());

/// How long a Quit waits for a restart under way. Longer than a project gets to
/// stop before it is killed (10s, `child::STOP_GRACE`), so only a restart that hangs
/// runs into it.
const RESTART_PATIENCE: std::time::Duration = std::time::Duration::from_secs(15);

/// How long a replacement waits for the process it is replacing.
///
/// `shutdown` kills the sessions and waits on them, so this is the tail of that,
/// not a guess about startup. Bounded because the alternative is a window that
/// never appears: if the old process is somehow still there, saying so beats
/// waiting in silence.
const HANDOFF_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Spelled once, because the writer and the reader are one protocol and drifted
/// apart in a subtler way than a rename: see [`handoff_args`].
const WAIT_FOR_PID: &str = "--wait-for-pid";

/// How long the splash gets to replace itself with the board before `navigate`
/// is used instead.
///
/// Slack, not a measurement: the page is on loopback and lands in milliseconds.
/// It is long enough that a slow first paint is never mistaken for a failed
/// hand-off, and short enough that the fallback is not itself a hang.
const HANDOFF_REPLACE_GRACE: std::time::Duration = std::time::Duration::from_secs(4);

/// How long the launch waits to hear whether a newer release is out before it
/// starts the checkouts without asking.
///
/// Paid on every launch of a release build, so short: the lookup is one GitHub
/// request and lands in well under a second when the network is there. A
/// network that is not gets no offer, and the hourly bar asks later.
const LAUNCH_CHECK: std::time::Duration = std::time::Duration::from_secs(3);

/// macOS keeps its real traffic lights over a transparent titlebar; everywhere
/// else the window is frameless and the SPA draws its own controls.
const CHROME: Chrome = if cfg!(target_os = "macos") {
    Chrome::Overlay
} else {
    Chrome::Custom
};

/// WSLg's virtual GPU mis-renders WebKitGTK's accelerated compositing layers as
/// stray white tiles — a white box on top of the UI, and white smears left
/// behind as hover states repaint. Forcing the software paint path removes both.
/// The cost is GPU-accelerated compositing, which does not matter for a terminal
/// board; the app already treats software rendering as the correct fallback.
///
/// Gated to WSL so a real Linux desktop with a working GPU keeps compositing, and
/// skipped when either variable is already set so the choice stays overridable
/// from the environment. Must run before GTK/WebKit start their web process,
/// hence the very top of `main`.
#[cfg(target_os = "linux")]
fn wsl_render_workaround() {
    let under_wsl = std::env::var_os("WSL_DISTRO_NAME").is_some()
        || std::fs::read_to_string("/proc/version")
            .map(|v| v.to_ascii_lowercase().contains("microsoft"))
            .unwrap_or(false);
    if !under_wsl {
        return;
    }
    for var in [
        "WEBKIT_DISABLE_DMABUF_RENDERER",
        "WEBKIT_DISABLE_COMPOSITING_MODE",
    ] {
        if std::env::var_os(var).is_none() {
            std::env::set_var(var, "1");
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn wsl_render_workaround() {}

/// A poisoned lock here is still readable, and refusing it is worse than reading it.
///
/// Both of these hold an `Option` the code takes whole — the bootstrap server's
/// abort handle and the running daemon — so there is no half-written state for
/// poisoning to protect. `unwrap` instead would mean one panic anywhere in the
/// shell turning "quit" and "restart" into panics of their own, in the process
/// that owns the window and every child daemon. `orchd::host` says the same at
/// more length.
fn poisoned_is_still_usable<T>(poisoned: std::sync::PoisonError<T>) -> T {
    // See `orchd::host`'s `locked`: recovering without a line in the log makes
    // "the shell kept going" a guess.
    tracing::warn!("recovered a poisoned lock; a thread panicked holding it");
    poisoned.into_inner()
}

fn main() {
    // First, so every daemon, session and tool started below inherits the default.
    orchd::headroom::drop_inherited_oom_protection();

    // Before anything opens a window: a one-shot for the person who wants the
    // entry written now, or written again somewhere the refresh below declines to
    // touch. The launch-time refresh covers the ordinary case.
    if std::env::args().any(|a| a == "--install-desktop-entry") {
        // The one branch of this binary that is a command line rather than a
        // window, so it is the one place a print reaches a person.
        #[expect(
            clippy::print_stdout,
            clippy::print_stderr,
            reason = "run from a shell, never from the launcher"
        )]
        match install_desktop_entry() {
            Ok(Some(path)) => println!("wrote {}", path.display()),
            Ok(None) => println!("already current"),
            Err(e) => {
                eprintln!("could not write the launcher entry: {e:#}");
                std::process::exit(1);
            }
        }
        return;
    }

    /* **A link is a second launch on Linux**, and the first one is still running:
    `xdg-open` starts this binary again with the URL, and it cannot open a window
    of its own — the host's port and lock are taken. So it hands the link over
    and is done. **Before the logger**, because installing it rotates the log:
    a link clicked five times would have pushed the running app's own log out of
    the window. When nothing takes it, this is the launch, and the host opens it
    once it is up. */
    // First, because everything below reads the config dir: the link hand-off,
    // the logger, the remembered PATH and the host file.
    orchd_serve::host::take_the_hosts_config_dir();

    let handed = match orchd_serve::link::in_args(std::env::args()) {
        Some(url) => match orchd_serve::link::forward(orchd_serve::host::port(), &url) {
            Ok(()) => return,
            Err(e) => Some((url, e)),
        },
        None => None,
    };

    wsl_render_workaround();

    // Both from the library, so a checkout's own child daemon logs the same lines
    // to the same kind of file rather than into a pipe nobody drains.
    orchd::logging::init("orchd=info,orchestrator_desktop=info", true);
    // Right after the logger exists, since the hook writes through it.
    orchd::logging::install_panic_hook();
    /* The panic hook's other half, and it covers what a panic hook structurally
    cannot: an uncaught Objective-C exception aborts without unwinding, so nothing
    Rust installs ever runs and the log simply stops. See the module. */
    #[cfg(target_os = "macos")]
    appkit_abort::log_uncaught_exceptions();
    /* The same gap on Linux, reached by a different mechanism: GDK calls `g_error`
    when the Wayland connection turns invalid, which aborts without unwinding too.
    Before the window, because the writer can only be set once and must be in place
    before GTK says anything. See the module for the two this app has died on. */
    #[cfg(target_os = "linux")]
    glib_log::log_glib_messages();

    if let Some((url, refused)) = handed {
        tracing::info!("no running app took the link, so this is the app: {refused:#}");
        take_link(url);
    }

    // Held from the first thing `main` does that can be slow, because the phases
    // before the daemon are the ones a person launching from Finder pays for and
    // a person typing `cargo run` does not. `adopt_login_path` is the clearest
    // case: it returns immediately at a terminal and runs somebody's whole zsh
    // config from a launcher.
    let mut phases = orchd::timing::Phases::start();

    // Before the daemon, because everything it looks up — `gh` for the credential,
    // `node` for the review queue, `claude` for a session — is a PATH lookup made
    // from this process's environment.
    adopt_login_path();
    phases.mark("login-path");

    // After the logger so a write is visible, and before the window because the
    // point of it is the launcher: an install that carries no entry writes one
    // here, and a mise upgrade that moved the binary rewrites it.
    refresh_launcher_entry();
    phases.mark("launcher");

    // After the logger, so the wait can say what it is waiting for, and well before
    // `orchd::start`: a replacement must not touch the lock, the port or the hook
    // settings while the process it is replacing still holds them.
    await_handoff();
    // Nearly always zero. Non-zero only on a self-restart, where it is the
    // process being replaced taking its sessions down.
    phases.mark("handoff");
    phases.log("shell start");

    // Tauri owns the main thread, so the async half gets its own runtime. It is
    // never dropped — `App::run` does not return — which is what keeps the
    // daemon's pollers and pty readers alive for the life of the window.
    #[expect(
        clippy::expect_used,
        reason = "no runtime is no app; there is nothing to degrade to"
    )]
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("building the tokio runtime");
    let handle = rt.handle().clone();
    let _ = RT.set(handle.clone());

    #[expect(
        clippy::expect_used,
        reason = "a window that will not build is a launch that has already failed"
    )]
    let app = with_app_menu(tauri::Builder::default().plugin(tauri_plugin_dialog::init()))
        .setup(move |app| {
            let app_handle = app.handle().clone();
            let rt = handle.clone();

            /* **One window, configured or not.** First run used to raise a
            second application here — its own HTTP server, router, guard and page,
            with a titlebar that had to learn the macOS window-drag rule all over
            again. The host serves the board with no checkouts open instead, and
            `web/js/open.js` is the screen that fills it. A failure is shown rather
            than propagated: `?` would surface as a panic from `build()`, and
            "already running" deserves a sentence in a dialog, not a backtrace
            nobody launched a GUI to read. */
            if let Err(e) = open(&app_handle, &rt, None) {
                fail(&app_handle, &format!("{e:#}"));
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("building the application");

    app.run(|app_handle, event| {
        // Recorded as it happens, not at exit: by the time the app is exiting the
        // window has already been destroyed, and there is nothing left to measure.
        // `Moved` as well as `Resized`, or dragging the window somewhere is never
        // written down and the next launch reopens at the last place it was
        // *resized* — which reads as the position being ignored.
        if let tauri::RunEvent::WindowEvent {
            event: tauri::WindowEvent::Resized(_) | tauri::WindowEvent::Moved(_),
            ..
        } = &event
        {
            remember_window(app_handle);
            /* AppKit lays the titlebar out again on every resize, which puts the
            lights back where it wants them — so #29's fix is re-applied here rather
            than only at startup. Leaving full screen is a resize too, which is the
            transition that would otherwise strand them. */
            #[cfg(target_os = "macos")]
            align_traffic_lights();
        }
        // A deep link, which macOS delivers to the running app rather than by
        // launching it again (`link`).
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Opened { urls } = &event {
            for url in urls {
                take_link(url.to_string());
            }
        }
        if let tauri::RunEvent::Exit = &event {
            finish_restart();
        }
        if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
            // Hold the loop open just long enough to take the children with us.
            api.prevent_exit();
            // Once: a second request while the children stop is the same exit.
            if EXITING.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            /* **Gone from the screen first, stopped after, off this thread.**
            Stopping the children waits for each checkout's daemon to end its
            sessions and exit, measured at 1.2s for the sessions and 5.8s for the
            process. Waited for here, on the event loop, the window could neither
            close nor redraw, and the desktop called it not responding. The order
            the restart depends on is kept: children gone, then the replacement,
            then the exit. */
            for window in app_handle.webview_windows().values() {
                let _ = window.hide();
            }
            let ah = app_handle.clone();
            std::thread::spawn(move || {
                shutdown();
                /* **The successor starts here, not on the main thread.** The
                closure below may never run: a Quit ends the main loop first, and
                waits in `finish_restart` for this thread. A spawn does not need the
                main thread, and the successor waits for this pid before it takes the
                lock, so the order holds: children gone, the successor, then the
                exit. */
                if RESTART.load(std::sync::atomic::Ordering::SeqCst) {
                    relaunch();
                    // Also after a failed start: there is nothing left to wait for.
                    let (tried, wake) = &SUCCESSOR_TRIED;
                    *tried.lock().unwrap_or_else(poisoned_is_still_usable) = true;
                    wake.notify_all();
                }
                let main = ah.clone();
                let ran = ah.run_on_main_thread(move || {
                    main.cleanup_before_exit();
                    // `None` is a user closing the window; `Some` came from an
                    // `exit(n)` of ours, and a failed start that reports success
                    // is a lie to whatever launched us.
                    std::process::exit(code.unwrap_or(0));
                });
                // The loop is held open, so this only happens if it is already
                // gone; the exit still has to happen.
                if ran.is_err() {
                    std::process::exit(code.unwrap_or(0));
                }
            });
        }
    });
}

/// Take a file dropped on the webview natively, with its real path.
///
/// **WebKitGTK gives the page nothing to type.** A file manager's drop reached the
/// page's `drop` with neither the path nor the bytes, so the HTML5 route that
/// serves macOS typed nothing here. GTK has the URIs, so they are read off the
/// webview's own `drag-data-received`, which WebKit asks for while the drag moves.
///
/// **Only a drop that carried files is taken**, and only by the drag that carried
/// them: the paths are kept with their `DragContext`, so a file drag that left
/// without dropping cannot hand its paths to the rail's next row drag. Everything
/// else returns `false` and WebKit handles it, which is what keeps the rail's own
/// drag-and-drop alive. `drag-motion` is not touched, so the page still sees
/// `dragover` and draws where the drop will land.
#[cfg(target_os = "linux")]
fn wire_file_drops(window: &tauri::WebviewWindow) {
    use gtk::prelude::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    fn find_view(w: &gtk::Widget) -> Option<gtk::Widget> {
        if w.type_().name() == "WebKitWebView" {
            return Some(w.clone());
        }
        let c = w.downcast_ref::<gtk::Container>()?;
        c.children().iter().find_map(find_view)
    }
    let gtk_win = match window.gtk_window() {
        Ok(w) => w,
        Err(e) => return tracing::warn!("no gtk window for file drops: {e:#}"),
    };
    let Some(view) = find_view(gtk_win.upcast_ref()) else {
        return tracing::warn!("no webview widget to take file drops on");
    };
    /// The paths a drag carried, and the drag that carried them.
    type Held = Option<(gtk::gdk::DragContext, Vec<std::path::PathBuf>)>;
    let held: Rc<RefCell<Held>> = Rc::default();
    {
        let held = held.clone();
        view.connect_drag_data_received(move |_, ctx, _, _, data, _, _| {
            let paths: Vec<_> = data
                .uris()
                .iter()
                .filter_map(|u| gtk::gio::File::for_uri(u).path())
                .collect();
            if !paths.is_empty() {
                *held.borrow_mut() = Some((ctx.clone(), paths));
            }
        });
    }
    let win = window.clone();
    view.connect_drag_drop(move |_, ctx, _, _, time| {
        let taken = held.borrow_mut().take();
        let Some((_, paths)) = taken.filter(|(from, _)| from == ctx) else {
            return false;
        };
        ctx.drop_finish(true, time);
        tracing::info!(files = paths.len(), "file drop");
        hand_drop(&win, &paths);
        true
    });
}

/// Hand files dropped on the window to the page, which types their paths into the
/// session the drop was over. Where it landed is the page's call: it saw the
/// `dragover`s, and a position from here would need the webview's zoom to mean
/// anything in CSS pixels.
#[cfg(target_os = "linux")]
fn hand_drop(win: &tauri::WebviewWindow, paths: &[std::path::PathBuf]) {
    let list = paths
        .iter()
        .map(|p| js_string(&p.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(",");
    // `eval` is the whole channel, as for the menu: see `with_app_menu`.
    if let Err(e) = win.eval(format!("window.orchDrop && window.orchDrop([{list}])")) {
        tracing::warn!("could not hand a drop to the page: {e}");
    }
}

/// A string as a JavaScript literal. A path may hold any character but NUL, and
/// this is code the page runs, so everything that could end the literal or the
/// line is escaped rather than trusted to be absent.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn js_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() || c == '\u{2028}' || c == '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Open a deep link now if the host is up, else once it is.
fn take_link(url: String) {
    let mut queued = LINKS.lock().unwrap_or_else(poisoned_is_still_usable);
    let server = SERVER
        .get()
        .map(|s| s.lock().unwrap_or_else(poisoned_is_still_usable));
    match server.as_ref().and_then(|s| s.as_ref()) {
        Some(serving) => deliver_link(&serving.host, &url),
        None => queued.push(url),
    }
}

fn deliver_link(host: &orchd_serve::host::Host, url: &str) {
    match orchd_serve::link::resolve(url) {
        Ok(file) => host.open_link(file),
        Err(e) => tracing::warn!("ignored a link: {e:#}"),
    }
}

/// The id the Settings item is recognised by in [`with_app_menu`].
#[cfg(target_os = "macos")]
const SETTINGS_ITEM: &str = "settings";

/// The id of the ⌘W item that replaces Tauri's Close Window, in [`with_app_menu`].
#[cfg(target_os = "macos")]
const CLOSE_ITEM: &str = "close";

/// The id of the Help menu's "Orchestrator Help", in [`with_app_menu`].
#[cfg(target_os = "macos")]
const HELP_ITEM: &str = "help";

/// Put `Settings…` in the macOS application menu, where the platform says it lives.
///
/// The SPA has its own gear and no chord for it, so on a Mac the menu bar was the
/// one place a user looks first and found nothing. Only there: everywhere else this
/// window is frameless and carries no menu bar at all.
///
/// Built by amending [`Menu::default`](tauri::menu::Menu::default) rather than by writing the whole menu out,
/// so About, Services, Hide and Quit stay whatever Tauri makes them. The app
/// submenu is its first item, and About plus its separator are that submenu's
/// first two, which is why the pair goes in at 2: About, separator, `Settings…`,
/// separator, Services, as every other Mac application reads.
///
/// **And ⌘W is ours, not the window's.** The default menu carries Close Window
/// twice, in File and in Window, and closing the one window quits the app with
/// every session in it and nothing said. Both go, and one `Close` in File hands
/// the chord to the page, which closes what has the keyboard (`web/app.js`).
/// Found by its text, because a predefined item's id is random; a failure to
/// find it leaves Tauri's item where it was, which is the old behaviour.
///
/// A failure anywhere here loses the item, not the menu: the window matters more
/// than the shortcut to a panel that has a button.
#[cfg(target_os = "macos")]
fn with_app_menu(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};

    builder
        .menu(|app| {
            let menu = Menu::default(app)?;
            let items = menu.items()?;
            let Some(app_menu) = items.first().and_then(|i| i.as_submenu()) else {
                tracing::warn!("no application submenu to hang Settings on");
                return Ok(menu);
            };
            let item =
                MenuItem::with_id(app, SETTINGS_ITEM, "Settings\u{2026}", true, Some("Cmd+,"))?;
            app_menu.insert(&PredefinedMenuItem::separator(app)?, 2)?;
            app_menu.insert(&item, 2)?;

            let mut file = None;
            for sub in items.iter().filter_map(|i| i.as_submenu()) {
                let Ok(entries) = sub.items() else { continue };
                // From the end, so a removal does not move the ones still to look at.
                for (at, entry) in entries.iter().enumerate().rev() {
                    let close = entry
                        .as_predefined_menuitem()
                        .and_then(|p| p.text().ok())
                        .is_some_and(|t| t.replace('&', "") == "Close Window");
                    if close {
                        sub.remove_at(at)?;
                    }
                }
                if sub.text().is_ok_and(|t| t == "File") {
                    file = Some(sub.clone());
                }
            }
            match file {
                Some(file) => {
                    let close = MenuItem::with_id(app, CLOSE_ITEM, "Close", true, Some("Cmd+W"))?;
                    file.insert(&close, 0)?;
                }
                None => tracing::warn!("no File submenu to hang Close on"),
            }

            /* **The Help menu opens the app's own help**, the legend the `?` button
            shows. Tauri's default Help menu is empty, and macOS puts its own "Help"
            item and search field in it, which have no help book here to open.
            No shortcut: `⌘?` is the system's, for searching the Help menu. */
            match items
                .iter()
                .filter_map(|i| i.as_submenu())
                .find(|s| s.text().is_ok_and(|t| t == "Help"))
            {
                Some(help) => {
                    let item =
                        MenuItem::with_id(app, HELP_ITEM, "Orchestrator Help", true, None::<&str>)?;
                    help.insert(&item, 0)?;
                }
                None => tracing::warn!("no Help submenu to hang the app's help on"),
            }
            Ok(menu)
        })
        .on_menu_event(|app, event| {
            let call = if event.id() == SETTINGS_ITEM {
                "window.orchSettings && window.orchSettings()"
            } else if event.id() == CLOSE_ITEM {
                "window.orchClose && window.orchClose()"
            } else if event.id() == HELP_ITEM {
                "window.orchHelp && window.orchHelp()"
            } else {
                return;
            };
            let Some(win) = app.get_webview_window("main") else {
                return;
            };
            /* The page is a remote origin, so there is no IPC to call: this crate
            exposes none on purpose (see the module docs). `eval` is the whole
            channel, and the names are `web/app.js`'s. Guarded because the same
            window shows the splash and the first-run page, neither of which
            has an SPA in it. */
            if let Err(e) = win.eval(call) {
                tracing::warn!("could not run {call} from the menu: {e}");
            }
        })
}

/// No menu bar off macOS: the window is frameless and the SPA draws its own chrome.
#[cfg(not(target_os = "macos"))]
fn with_app_menu(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    builder
}

/// Below this the three-column grid stops being three columns.
const MIN_SIZE: (f64, f64) = (1000.0, 600.0);

/// The size to open the board at: the one you left it, or 20% up on the 1440x900
/// this started at — three columns and a terminal want the room.
fn board_size() -> (f64, f64) {
    orchd::store::load_window()
        .and_then(|r| r.size())
        .map(|(w, h)| (w as f64, h as f64))
        .unwrap_or((1728.0, 1080.0))
}

/// Configured already: build the window on the splash and boot the daemon.
fn open(
    app_handle: &AppHandle,
    rt: &tokio::runtime::Handle,
    main: Option<std::path::PathBuf>,
) -> Result<()> {
    let splash = splash_url().context("preparing the splash")?;
    /* **The splash opens at the board's size and place, never as a small card.**
    Growing a card into the board on hand-off took two resizes (the saved size,
    then the saved maximise) with the splash repainting through both, and where
    a compositor places the window it left the board hanging off the spot the
    card was centred on. The splash page is a centred flex column, so it is a
    wordmark in the middle of the window, which is what a splash looks like
    anyway. */
    build_window(
        app_handle,
        WebviewUrl::External(splash),
        board_size(),
        MIN_SIZE,
        true,
    )?;
    boot_daemon(app_handle.clone(), rt.clone(), main);
    Ok(())
}

/// Build the one window, on whatever page it opens on.
///
/// Called once. The daemon boot and the first-run commit both `navigate` this
/// window rather than building another — a second window would mean two of every
/// window command and two things for the exit hook to reason about.
fn build_window(
    app_handle: &AppHandle,
    url: WebviewUrl,
    size: (f64, f64),
    min: (f64, f64),
    center: bool,
) -> Result<()> {
    let mut phases = orchd::timing::Phases::start();
    /* Read once, here, because `transparent` is a property of the window at the
    moment it is built and no runtime call takes it back. The theme's opacity is
    what moves day to day; this only decides whether there is anything behind the
    board to show. Off unless `host.json` says otherwise — see
    [`orchd_serve::host::HostFile::see_through_window`] for why that is the safe way
    round.

    macOS needs one more thing, and it is in `tauri.conf.json` rather than here:
    `macOSPrivateApi`, without which `transparent` is accepted and does nothing.
    It is on unconditionally because the config cannot read a runtime setting,
    and its one real cost — the Mac App Store refuses an app that uses it — is
    not a cost this app pays: it ships as a dmg. */
    let see_through = orchd_serve::host::see_through_window();
    let mut builder = WebviewWindowBuilder::new(app_handle, "main", url)
        .title("Orchestrator")
        .transparent(see_through)
        /* **The ground is the app's, not the toolkit's white.** A webview paints
        white until a document says otherwise, and there are two moments here
        when nothing has: while the splash is still being fetched, and across the
        navigate to the daemon. Both showed as the page in the top-left corner
        with white filling the rest of the window, because the surface is already
        board-sized while the document is not. `background_color` on this builder
        sets the window *and* the webview, so there is no white to flash.
        A see-through window gives that job up: an opaque ground would be the one
        thing the alpha in `--ground` could never see past. The flash it guards
        against becomes a flash of desktop rather than of white, which is the
        trade the setting asks for. */
        .background_color(tauri::window::Color(
            0x10,
            0x10,
            0x10,
            if see_through { 0x00 } else { 0xFF },
        ))
        .inner_size(size.0, size.1)
        .min_inner_size(min.0, min.1);
    /* **Where it was, or centred — never left to the window manager.** Only the
    size used to be remembered, so placement was the WM's guess and the window
    turned up somewhere new on every launch. Centring alone is not the answer
    either: on a multi-head desktop the centre of the *virtual* screen is the
    seam between two monitors, which is how a centred splash ends up looking
    like it landed at random. */
    /* Applied *after* the window exists, not through the builder — see below.
    Both halves are the compositor's business where the app cannot place a
    window ([`can_place_windows`]), and asking anyway is not harmless: it is
    what wrote (0,0) into the file that then suppressed the centring. */
    /* **The rail reorders by HTML5 drag-and-drop, and on macOS the native handler
    eats it.** wry registers an `NSDraggingDestination` on the webview whenever this
    is left on, and that destination answers `draggingEntered` and
    `draggingUpdated` before the page does — so `dragover` and `drop` never reach
    JS. `dragstart` still fires, because it is page-side, which is why the row
    ghost follows the pointer and the release does nothing. The tell in #19 was
    the cursor: `effectAllowed = 'move'` cannot draw a copy badge, and
    `NSDragOperationCopy` is what that destination returns. So there a file drop
    is the page's (`app.js`): the bytes, saved to the session's scratchpad.
    Off on Linux too, where wry's handler took no file drop at all on WebKitGTK
    2.52: it only counts a drag whose GTK target id is 2, and that id is WebKitGTK's
    private numbering. Linux has [`wire_file_drops`] instead. */
    builder = builder.disable_drag_drop_handler();
    let rec = orchd::store::load_window().unwrap_or_default();
    let restore_to = rec.pos().filter(|_| can_place_windows());
    if restore_to.is_none() && center && can_place_windows() {
        builder = builder.center();
    }

    #[cfg(target_os = "macos")]
    {
        use tauri::TitleBarStyle;
        builder = builder
            .title_bar_style(TitleBarStyle::Overlay)
            .hidden_title(true);
    }
    #[cfg(not(target_os = "macos"))]
    {
        // Frameless. The SPA — and the first-run page — draw the controls and the
        // resize edges; see `Chrome::Custom` and `firstrun.html`.
        builder = builder.decorations(false);
    }

    // `_window` because only the Linux arm reads it: `Ctrl+Shift+Tab` never reaches
    // the SPA on WebKitGTK — GTK's focus chain claims the backward-traversal chord
    // before the page can, while the forward one arrives fine, which is the
    // asymmetry the report describes. Intercept it at the gtk window and re-inject
    // the DOM event the keymap already handles.
    let _window = builder.build().context("opening the window")?;
    /* **`set_position` after the build, rather than the builder's `position`.**
    The builder places the window before its frame exists, so what comes back
    from `outer_position` afterwards is offset by the decoration — and since that
    value is what gets saved, every launch subtracted the frame again and the
    window walked up and left across the desktop until it fell off it. Measured:
    300,150 → 262,91 → 224,32 → 186,-27. Setting and reading through the same
    pair round-trips instead. */
    if let Some((x, y)) = restore_to {
        let _ = _window.set_position(tauri::LogicalPosition::new(x as f64, y as f64));
    }
    // Nothing to rescue where nothing was placed: the check reads a position that
    // is always (0,0) there, and the rescue is a `center()` that does nothing.
    if can_place_windows() {
        ensure_on_screen(&_window);
    }
    /* **The state belongs where the size does.** This window already opened at
    the board's size (see `open`), so there is nothing left for the hand-off to
    do — and applying the state there instead is what put the splash in a
    corner: maximising grew the surface under a page that had already painted,
    and the old frame showed at the origin of the new one until the document
    caught up. Applied before anything is drawn, the first frame is the final
    geometry. Last, so a later un-maximise goes back to the size and place set
    above. */
    restore_state(&_window, &rec);
    #[cfg(target_os = "linux")]
    {
        wire_session_switch_keys(&_window);
        wire_file_drops(&_window);
    }
    /* #29. The buttons are laid out when the window is created, so this is the
    earliest point they can be moved — and the measurement after it is what says
    they landed, both in the log and in `app-check`'s assertion. */
    #[cfg(target_os = "macos")]
    {
        align_traffic_lights();
        log_titlebar_metrics();
    }
    // The window exists here; it is not painted yet. Everything after this is
    // the webview fetching the page and the SPA waiting for its first snapshot,
    // which is the client's own half of the wait and is timed in the page.
    phases.mark("window");
    phases.log("window open");

    // WebKitGTK (WSLg especially) gives the webview no live input region until the
    // native window is resized once: on launch, clicks and the frameless resize
    // edges are dead until something nudges the window — collapsing a drawer is
    // what happens to do it by hand. A DOM repaint is not enough; it has to be a
    // real native resize. So grow the window a pixel and set it straight back,
    // just after it has had a moment to realise. Marshalled onto the main thread
    // because GTK window calls must not come from another one.
    #[cfg(not(target_os = "macos"))]
    {
        let ah = app_handle.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let grow = ah.clone();
            let _ = ah.run_on_main_thread(move || {
                if let Some(w) = grow.get_webview_window("main") {
                    if let Ok(s) = w.inner_size() {
                        let _ = w.set_size(tauri::PhysicalSize::new(s.width, s.height + 1));
                    }
                }
            });
            std::thread::sleep(std::time::Duration::from_millis(60));
            let back = ah.clone();
            let _ = ah.run_on_main_thread(move || {
                if let Some(w) = back.get_webview_window("main") {
                    if let Ok(s) = w.inner_size() {
                        let _ = w.set_size(tauri::PhysicalSize::new(s.width, s.height - 1));
                    }
                }
            });
        });
    }
    Ok(())
}

/// Start the host off the main thread, navigate the window to it, and stop the
/// first-run server if one was up.
///
/// **The app is the host, and every checkout is a child process.** It used to run
/// `orchd::start` in this process and point the webview at the daemon; now it
/// serves the page itself and spawns one `orchd` per checkout, which is what makes
/// several checkouts possible at all. The extra process was measured before it
/// was chosen: 2.7 ms and 9.3 MB, and CLAUDE.md carries the rest of the figures.
///
/// Two things follow from that and are easy to miss. The **instance lock is the
/// child's**, taken inside its own `orchd::start`, so a second app on the same
/// checkout now surfaces as a child that never reported ready rather than as this
/// process refusing to start. And the checkout comes from the child's own config:
/// this function passes a path when it has one (a first-run commit or a switch) and
/// otherwise lets the daemon read `main_checkout` for itself, which is why the row
/// the host records is read back from the child rather than assumed.
///
/// A `std::thread` rather than `rt.spawn` because this blocks on a child's ready
/// line — the same reason the resize nudge is a thread. An error has no terminal to
/// reach, so it lands in the OS dialog `fail` draws, back on the main thread.
/// Reached from a configured boot and from the first-run commit, so it must not
/// assume the window is on any particular page.
fn boot_daemon(
    app_handle: AppHandle,
    rt: tokio::runtime::Handle,
    main: Option<std::path::PathBuf>,
) {
    std::thread::spawn(move || {
        let mut phases = orchd::timing::Phases::start();
        // The checkouts to open. The one the caller just picked, else everything
        // the host file remembers — read here rather than in a child, because the
        // host needs them to key the rows it is about to record.
        let checkouts: Vec<std::path::PathBuf> = match main {
            Some(p) => vec![p],
            None => orchd_serve::host::remembered_checkouts(),
        };
        /* **Is there a release to offer before anything starts?** Asked now, so
        the lookup runs while the host binds; answered below, before a checkout
        starts and resumes its sessions. Not on a debug build, whose version is
        whatever the tree is, and not on a restart: that is this app coming back
        from an upgrade or a restart somebody asked for, and asking again there
        is asking twice. A forced offer is asked on any build, see
        `update::FORCE_LAUNCH_OFFER`. */
        let restarted = handoff_pid(&std::env::args().collect::<Vec<_>>()).is_some();
        let forced = std::env::var_os(orchd::update::FORCE_LAUNCH_OFFER).is_some();
        let asked = ((forced || !cfg!(debug_assertions)) && !restarted).then(|| {
            // mise names the app's tool from the config it finds here.
            let cwd = checkouts
                .first()
                .cloned()
                .or_else(|| std::env::var_os("HOME").map(std::path::PathBuf::from))
                .unwrap_or_else(|| std::path::PathBuf::from("/"));
            rt.spawn(async move {
                let lookup = tokio::task::spawn_blocking(move || orchd::update::launch_offer(&cwd));
                tokio::time::timeout(LAUNCH_CHECK, lookup)
                    .await
                    .ok()?
                    .ok()?
            })
        });
        /* **A fixed port, because the page's origin is where its settings live.**
        This was 0, on the reasoning that the URL is handed to the webview so
        nothing has to predict it and a stale process could never stop the app
        opening. Both halves are true and the conclusion was wrong: `localStorage`
        is keyed by origin and a port is part of one, so every launch got an empty
        store and the theme, the rail width, the drawer height and the pane widths
        reset each time. It reported as a settings pane that does not save —
        `host::PORT` has the rest. */
        let serving = match rt.block_on(orchd_serve::host::serve(
            orchd_serve::host::mint_token(),
            orchd_serve::host::port(),
            CHROME,
        )) {
            Ok(s) => s,
            Err(e) => {
                let ah = app_handle.clone();
                let _ = app_handle.run_on_main_thread(move || fail(&ah, &format!("{e:#}")));
                return;
            }
        };
        phases.mark("host");

        // Attach the window before the page can call it: the process that serves
        // the page is the one that can hold a Tauri handle, and a child daemon
        // never can.
        let control: Arc<dyn WindowControl> = Arc::new(TauriWindow {
            app: app_handle.clone(),
        });
        serving.host.attach_window(control);
        // For the next launch that is only a link. Best effort: without it a link
        // starts a second app that says "already running", which is where every
        // link was before this.
        if let Err(e) = orchd_serve::link::write_token(&serving.host.token) {
            tracing::warn!("could not leave the host token for links: {e:#}");
        }

        /* **The update, offered before a single checkout starts.** The window goes
        from the splash to the host's offer page and this thread waits for the
        answer; nothing has resumed, so waiting costs nothing. A restart that
        cannot happen falls through to an ordinary start on this build. */
        if let Some(offer) = asked.and_then(|a| rt.block_on(a).ok().flatten()) {
            tracing::info!(latest = %offer.latest, "offering the update before starting");
            let answered = serving.host.offer_launch_update(offer);
            replace_page(
                &app_handle,
                format!("http://127.0.0.1:{}/launch-update", serving.host.port),
                "",
                false,
            );
            if answered.recv() == Ok(orchd_serve::launch_update::Answer::Restart)
                && request_restart(&app_handle, None)
            {
                // Kept serving until the exit, where `shutdown` takes it.
                *SERVER
                    .get_or_init(|| Mutex::new(None))
                    .lock()
                    .unwrap_or_else(poisoned_is_still_usable) = Some(serving);
                return;
            }
        }
        phases.mark("launch update");

        // **A checkout that will not start is not a failed boot.** Every one is
        // tried, each on its own thread, and one bad path leaves the window open
        // on the rest — with N checkouts, refusing to open at all because of one
        // is how a single stale row costs you the app.
        // A first-run pick is a set the file has never seen, so record it before
        // anything can fail: what to open next launch is the decision the person
        // just made, not the subset that happened to start.
        orchd_serve::host::remember_checkouts(&checkouts);
        serving.host.open_remembered(&checkouts);
        /* **An empty host is a screen, not a failure**, and that is the whole of
        the first-run fold. Nothing configured is the ordinary first launch; a set
        of remembered checkouts that all refuse to start is a worse day but the
        same window, and the page says which and offers the recents. This used to
        `fail` — a dialog and an exit — which is how "no checkout is configured"
        became a second application to configure one. */
        if serving.host.checkouts().is_empty() {
            tracing::info!(
                "no checkout is open ({} remembered); the page shows the open screen",
                checkouts.len()
            );
        }
        phases.mark("daemon");
        tracing::info!(
            "serving {} checkout(s) on port {}",
            serving.host.checkouts().len(),
            serving.host.port
        );
        let url = serving.url();
        {
            // Under the link queue's lock, so a link arriving now is either queued
            // before the drain below or sees the server: never neither.
            let mut queued = LINKS.lock().unwrap_or_else(poisoned_is_still_usable);
            for url in queued.drain(..) {
                deliver_link(&serving.host, &url);
            }
            *SERVER
                .get_or_init(|| Mutex::new(None))
                .lock()
                .unwrap_or_else(poisoned_is_still_usable) = Some(serving);
        }

        /* Hand the window over. No geometry here: the splash already opened at
        the board's size, place and state (see `open` and `build_window`), and any
        resize now repaints the splash mid-hand-off. `#splash` tells the board to
        play the landing, the second half of the splash's motion. */
        replace_page(&app_handle, url, "#splash", true);
        phases.log("daemon ready");
    });
}

/// Replace the window's page with `url`, leaving no back entry, on the main thread.
///
/// The splash hands over this way, to the launch's update offer or to the board,
/// and the offer hands over to the board. `board` says the geometry is the
/// board's from here; `fragment` rides on the replace only, never on the
/// fallback `navigate`.
fn replace_page(app_handle: &AppHandle, url: String, fragment: &'static str, board: bool) {
    let ah = app_handle.clone();
    let _ = app_handle.run_on_main_thread(move || {
        let Some(w) = ah.get_webview_window("main") else {
            return;
        };
        if board {
            // From here the geometry is the board's, so it is worth remembering.
            BOARD_UP.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        match url.parse::<tauri::Url>() {
            Ok(u) => {
                /* **The splash must not survive as a back entry**, which is
                what `navigate` leaves behind: it is an ordinary load, so the
                board is pushed *on top of* the splash and the `data:` URL
                becomes the back item. One back navigation then lands on a
                static page whose only text is `starting daemon…`, with no
                forward item and a reload that reloads the splash — terminal,
                and reported as a daemon crash because from the window the two
                look identical (#14).

                `location.replace` overwrites the entry instead, so there is
                nothing to go back to whatever fires the navigation. **This is
                WKWebView's behaviour and only WKWebView's**: measured here,
                WebKitGTK keeps no such entry either way — `history.back()`
                does nothing on the board today. So Linux can neither reproduce
                it nor prove this fixes it, and the page-side half of #14 (the
                `Backspace` refusal in `app.js`) is the one that can be gated.

                Interpolated into a single-quoted string rather than escaped,
                because `Serving::url` is `http://127.0.0.1:<port>/?token=<hex>`
                and a port and 32 hex characters cannot carry a quote. The
                `navigate` fallback below carries no fragment, so a late hand-off
                simply opens the board still. */
                if let Err(e) = w.eval(format!("location.replace('{url}{fragment}')")) {
                    tracing::warn!("the replace hand-off did not run: {e}");
                }
                /* **A hand-off that silently does not happen is a window stuck
                on the splash for ever**, which is worse than the entry this
                removes. So the load is checked, and `navigate` is still there
                as the answer — today's behaviour, rather than today's failure.
                The page is on loopback and was fetched in a few milliseconds
                when measured, so this deadline is slack rather than a guess. */
                let back = w.clone();
                let ah = ah.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(HANDOFF_REPLACE_GRACE);
                    let _ = ah.run_on_main_thread(move || {
                        // Only the splash is a `data:` URL, so the scheme is
                        // the whole question, and the offer page is the one
                        // other page the board is handed over from.
                        let stuck = back.url().is_ok_and(|at| {
                            at.scheme() == "data"
                                || (at.path() == "/launch-update" && u.path() != at.path())
                        });
                        if stuck {
                            tracing::warn!("the page did not hand over; navigating instead");
                            if let Err(e) = back.navigate(u) {
                                tracing::error!("could not navigate to the daemon: {e}");
                            }
                        }
                    });
                });
            }
            Err(e) => tracing::error!("the daemon's own URL did not parse ({url}): {e}"),
        }
    });
}

/// Whether this platform lets a window know where it is and choose where to be.
///
/// **A Wayland client is neither told its position nor allowed to set one.** The
/// protocol has no window coordinates at all: placement belongs to the
/// compositor, `gtk_window_move` is ignored, and `gtk_window_get_position`
/// answers (0,0) for every window. So `inner_position` returns a real number that
/// is not a position, and `window.json` recorded `"x":0,"y":0` on every save while
/// the window sat wherever the user had dragged it. Restoring it then did nothing,
/// which is "remembering the position is broken" exactly as reported: nothing here
/// was wrong except the assumption that the question can be asked.
///
/// Read the way GDK itself picks a backend: `GDK_BACKEND` wins when it is set,
/// otherwise a `WAYLAND_DISPLAY` in the environment means Wayland. Asking GDK for
/// its display type would be the direct question, and it cannot be asked before
/// the display exists — this one can, and it is the same answer.
#[cfg(target_os = "linux")]
fn can_place_windows() -> bool {
    match std::env::var("GDK_BACKEND") {
        // A comma-separated preference list; the first one that works is used, and
        // wayland-first is the case that matters.
        Ok(b) => !b
            .split(',')
            .next()
            .unwrap_or_default()
            .eq_ignore_ascii_case("wayland"),
        Err(_) => std::env::var_os("WAYLAND_DISPLAY").is_none(),
    }
}

/// Everywhere else a window is placed by the application.
#[cfg(not(target_os = "linux"))]
fn can_place_windows() -> bool {
    true
}

/// Which display the window is on, as far as the display server will say.
///
/// **This is the one placement question Wayland answers.** A client is never told
/// where it is and may not move itself, but the compositor does tell a surface
/// which output it is being shown on, and GTK passes that through — so "which
/// screen was it on" is recordable even where "where was it" is not.
#[cfg(target_os = "linux")]
fn monitor_of(win: &tauri::WebviewWindow) -> Option<orchd::store::MonitorRef> {
    use gtk::prelude::*;
    let gw = win.gtk_window().ok()?;
    let display = gtk::gdk::Display::default()?;
    let m = display.monitor_at_window(&gw.window()?)?;
    let g = m.geometry();
    Some(orchd::store::MonitorRef {
        name: m.model().map(|s| s.to_string()).unwrap_or_default(),
        x: g.x(),
        y: g.y(),
        width: g.width(),
        height: g.height(),
    })
}

/// Elsewhere the position already says which screen, so there is nothing to record.
#[cfg(not(target_os = "linux"))]
fn monitor_of(_win: &tauri::WebviewWindow) -> Option<orchd::store::MonitorRef> {
    None
}

/// Put the window back the way it was left: maximised, fullscreen, or neither.
///
/// **Fullscreen is the only way to name a screen on Wayland.** `xdg_toplevel` has
/// no coordinates, so nothing can move a window to a monitor — but
/// `set_fullscreen` takes an output, and GTK exposes it as
/// `fullscreen_on_monitor`. That is why a window left fullscreen can come back on
/// the display it was on, and a merely *maximised* one lands wherever the
/// compositor puts it. It is a protocol limit, not an oversight.
fn restore_state(win: &tauri::WebviewWindow, rec: &orchd::store::WindowRecord) {
    if rec.is("fullscreen") {
        #[cfg(target_os = "linux")]
        if fullscreen_on_recorded_monitor(win, rec) {
            return;
        }
        let _ = win.set_fullscreen(true);
    } else if rec.is("maximized") {
        let _ = win.maximize();
    }
}

/// Fullscreen on the display the record names, if it is still attached.
///
/// Matched on geometry first: two of the three monitors this was written on report
/// the same model string, so a name alone is a coin toss between them. The name is
/// the fallback for a desk rearranged since, and only when it is unambiguous —
/// guessing between two screens is what this exists to stop.
#[cfg(target_os = "linux")]
fn fullscreen_on_recorded_monitor(
    win: &tauri::WebviewWindow,
    rec: &orchd::store::WindowRecord,
) -> bool {
    use gtk::prelude::{GtkWindowExt, MonitorExt};
    let Some(want) = rec.monitor.as_ref() else {
        return false;
    };
    let (Ok(gw), Some(display)) = (win.gtk_window(), gtk::gdk::Display::default()) else {
        return false;
    };
    let mut by_name = Vec::new();
    let mut exact = None;
    for i in 0..display.n_monitors() {
        let Some(m) = display.monitor(i) else {
            continue;
        };
        let g = m.geometry();
        if (g.x(), g.y(), g.width(), g.height()) == (want.x, want.y, want.width, want.height) {
            exact = Some(i);
            break;
        }
        if !want.name.is_empty() && m.model().map(|s| s.to_string()).as_deref() == Some(&want.name)
        {
            by_name.push(i);
        }
    }
    let Some(idx) = exact.or_else(|| (by_name.len() == 1).then(|| by_name[0])) else {
        tracing::info!(monitor = %want.name, "the display it was left on is not attached");
        return false;
    };
    let screen = GtkWindowExt::screen(&gw);
    let Some(screen) = screen else { return false };
    gw.fullscreen_on_monitor(&screen, idx);
    true
}

/// Put the window back on a monitor if the place it was told to open is not on one.
///
/// **A remembered position outlives the display it was remembered on.** Unplug the
/// second monitor, or dock somewhere with a different arrangement, and the saved
/// spot is a coordinate nothing can show — the window opens where no mouse can
/// reach it and the app looks like it failed to start. Cheaper to check than to
/// explain, and it only ever fires in that case: a position on any attached
/// monitor is left exactly as it is.
fn ensure_on_screen(win: &tauri::WebviewWindow) {
    let Ok(pos) = win.inner_position() else {
        return;
    };
    let Ok(monitors) = win.available_monitors() else {
        return;
    };
    // **An empty list is "cannot tell", not "off-screen".** Failing the other way
    // moves the window on a desktop that simply did not answer — which is the
    // complaint this function exists to fix, caused by the fix.
    if monitors.is_empty() {
        return;
    }
    // The window's own top-left, against each monitor's rectangle. A window mostly
    // off the edge is still reachable; one whose corner is on no monitor at all is
    // the case worth rescuing.
    let visible = monitors.iter().any(|m| {
        let (mp, ms) = (m.position(), m.size());
        pos.x >= mp.x
            && pos.y >= mp.y
            && pos.x < mp.x + ms.width as i32
            && pos.y < mp.y + ms.height as i32
    });
    if !visible {
        tracing::info!(
            x = pos.x,
            y = pos.y,
            "the remembered window position is on no attached monitor — centring instead"
        );
        let _ = win.center();
    }
}

/// Ask for a restart: verify there is a binary to come back as, then close the
/// window so the exit path tears the daemon down and `relaunch` starts the
/// replacement. Called off the main thread (a window command or a bootstrap request),
/// where `close` belongs — wry panics if it is handled on the main thread.
///
/// `into` is another build to come back as; `None` comes back as this one.
fn request_restart(app: &AppHandle, into: Option<std::path::PathBuf>) -> bool {
    let target = match into.clone() {
        Some(exe) => Ok(exe),
        None => launcher_target(),
    };
    match target {
        Ok(exe) if exe.exists() => {
            if let Ok(mut slot) = RESTART_INTO.lock() {
                *slot = into;
            }
            RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.close();
            }
            true
        }
        Ok(exe) => {
            tracing::error!(
                "not restarting: {} does not exist, sessions kept",
                exe.display()
            );
            false
        }
        Err(e) => {
            tracing::error!("not restarting: no path to this binary ({e:#}), sessions kept");
            false
        }
    }
}

/// The splash page as a `data:` URL.
///
/// Not the daemon's own page, because at this point the daemon is not up yet, and
/// on first run there is no checkout to start one with. The splash is passive: it
/// draws identity while the daemon starts and needs no IPC, so the markup itself
/// is the whole asset. It used to be written to `<config_dir>/splash.html` on
/// every launch and loaded as `file://`, which left a file behind for a page that
/// is on screen for about a second and had a write to fail on before any window
/// existed.
fn splash_url() -> Result<tauri::Url> {
    // Percent-encoded rather than base64, so there is no dependency and the
    // markup stays readable in a debugger. Every byte outside the unreserved set
    // is encoded: `#` (the CSS colours) would otherwise end the URL as a fragment,
    // and `%` would start an escape.
    let mut encoded = String::with_capacity(splash_html().len() * 2);
    for b in splash_html().bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    format!("data:text/html;charset=utf-8,{encoded}")
        .parse()
        .context("the splash data URL")
}

/// The product's name, as Geist's outlines for one word with one path a letter, so the
/// splash can type it in without loading a font. The board's landing (`#landing` in
/// `web/index.html`) pastes this same file, and a test in the host holds the two equal:
/// the landing starts from the splash's last frame, so a difference is a visible jump.
const WORDMARK: &str = include_str!("../../web/wordmark.svg");

/// The splash markup: the mark, the name and the status line, on orchd's own
/// near-black ground. Self-contained — no font and no script, so nothing loads before
/// it paints.
///
/// **The motion is the mark explaining itself**, in four beats: the ink chevron lands
/// like a shell opening, the amber one slides out of it (one prompt becomes two), the
/// name types in after the cursor, and then only the cursor repeats, blinking at a
/// terminal's beat. Nothing else loops, because a loop is what says "starting" — and
/// the amber chevron holds still, since a nudge that happened to be mid-swing at the
/// hand-off was a wiggle the board's landing then had to undo.
///
/// **The layout is the landing's**, value for value: the board opens on a copy of this
/// last frame and flies the mark into the titlebar, so the ground, the 76px mark, the
/// 24px name, the 18px gap and the status line must match `.landing` in `app.css`.
fn splash_html() -> String {
    // One delay a letter, from the moment the cursor appears.
    let letters: String = (1..=WORDMARK.matches("<path").count())
        .map(|n| {
            let ms = 760 + 32 * (n - 1);
            format!(".wordmark path:nth-child({n}){{animation-delay:{ms}ms}}")
        })
        .collect();
    format!(
        r##"<!doctype html><html><head><meta charset="utf-8"><style>
  html,body{{height:100%;margin:0}}
  body{{background:#101010;display:flex;flex-direction:column;
    align-items:center;justify-content:center;gap:18px;
    font-family:ui-monospace,'SF Mono',Menlo,Consolas,monospace;
    -webkit-font-smoothing:antialiased;user-select:none;cursor:default}}
  .mark{{display:block}}
  .ink{{animation:type .28s cubic-bezier(.16,1,.3,1) .12s backwards}}
  .amb{{animation:fork .44s cubic-bezier(.34,1.56,.64,1) .4s backwards}}
  .cur{{animation:appear 0s .76s backwards,blink 1.06s steps(1,end) .76s infinite}}
  .wordmark{{display:block;height:24px;width:auto;color:#D2D2D2}}
  .wordmark path{{animation:appear 0s backwards}}
  {letters}
  @keyframes type{{from{{transform:translateX(-10px);opacity:0}}}}
  @keyframes fork{{from{{transform:translateX(-28px);opacity:0}}20%{{opacity:1}}}}
  @keyframes appear{{from{{opacity:0}}}}
  @keyframes blink{{50%{{opacity:0}}}}
  @media(prefers-reduced-motion:reduce){{.ink,.amb,.cur,.wordmark path{{animation:none}}}}
  .boot{{position:fixed;left:0;right:0;bottom:22px;text-align:center;font-size:11.5px;color:#787878}}
  .ver{{position:fixed;top:16px;right:16px;font-size:11px;color:#787878}}
</style></head><body>
  <span class="ver">v{version}</span>
  <svg class="mark" viewBox="0 0 120 120" width="76" height="76" fill="none" stroke-width="13"
       stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path class="ink" stroke="#E8E8EA" d="M18 34 44 60 18 86"/>
    <path class="amb" stroke="#E0A244" d="M46 34 72 60 46 86"/>
    <path class="cur" stroke="#E8E8EA" d="M86 86h16"/>
  </svg>
  {wordmark}
  <div class="boot">starting daemon…</div>
</body></html>"##,
        version = env!("CARGO_PKG_VERSION"),
        wordmark = WORDMARK.trim(),
    )
}

/// Make `Ctrl+Shift+Tab` reach the SPA on WebKitGTK.
///
/// `Ctrl+Tab` and `Ctrl+Shift+Tab` are GTK focus-chain accelerators. GTK runs them
/// in the toplevel's own `key-press-event` handler *before* the event is propagated
/// to the focused widget — the webview — so the backward chord is consumed and the
/// page's keydown listener never fires. The forward one happens to survive, which is
/// the exact asymmetry the report names.
///
/// `connect_key_press_event` runs before that default handler, so this sees the
/// chord first. When it is the backward one — Shift+Tab is delivered as the
/// `ISO_Left_Tab` keyval, not `Tab` with a shift bit — it re-injects the very
/// keydown the SPA's keymap already understands and returns `Stop`, which skips
/// GTK's focus move. The forward chord is left untouched precisely because it works.
#[cfg(target_os = "linux")]
fn wire_session_switch_keys(window: &tauri::WebviewWindow) {
    use gtk::prelude::*;
    let gtk_win = match window.gtk_window() {
        Ok(w) => w,
        Err(e) => return tracing::warn!("no gtk window for the previous-session key: {e:#}"),
    };
    let webview = window.clone();
    gtk_win.connect_key_press_event(move |_, ev| {
        use gtk::gdk;
        let ctrl = ev.state().contains(gdk::ModifierType::CONTROL_MASK);
        let shift = ev.state().contains(gdk::ModifierType::SHIFT_MASK);
        let key = ev.keyval();
        let backward = ctrl
            && (key == gdk::keys::constants::ISO_Left_Tab
                || (key == gdk::keys::constants::Tab && shift));
        if backward {
            // isTrusted is false, which the keymap does not check; it reads only
            // key/ctrlKey/shiftKey, and this is the shape it switches on.
            let _ = webview.eval(
                "window.dispatchEvent(new KeyboardEvent('keydown',\
                 {key:'Tab',ctrlKey:true,shiftKey:true}))",
            );
            return gtk::glib::Propagation::Stop;
        }
        gtk::glib::Propagation::Proceed
    });
}

/// Take the daemon's children down before the process goes.
/// Write down how big the window is, so the next launch opens the same way.
///
/// Logical pixels, not physical: the physical size is multiplied by the display's
/// scale factor, and handing that back to `inner_size` grows the window by that
/// factor on every restart.
///
/// Called on every resize. That is a small file written a few times while you drag
/// an edge, which is cheaper than the alternative of not knowing the size when it
/// matters.
fn remember_window(app: &AppHandle) {
    // Nothing before the board: see [`BOARD_UP`].
    if !BOARD_UP.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    /* **The size of a maximised window belongs to the screen, not to the window**,
    so it is not recorded: restoring into it opens every launch full-screen with
    nothing to un-maximise back to. What *is* recorded is that it was maximised,
    over whatever size was last written — otherwise a window left maximised
    comes back at the size it had before, which is "the geometry is not
    remembered" as reported. Fullscreen counts as maximised here: the window
    comes back maximised rather than fullscreen, because a window that reopens
    with no chrome and no way out is worse than one a click puts back. */
    let full = win.is_fullscreen().unwrap_or(false);
    if full || win.is_maximized().unwrap_or(false) {
        let mut rec = orchd::store::load_window().unwrap_or_default();
        rec.state = Some(if full { "fullscreen" } else { "maximized" }.to_string());
        rec.monitor = monitor_of(&win).or(rec.monitor);
        orchd::store::save_window(&rec);
        return;
    }
    let Ok(scale) = win.scale_factor() else {
        return;
    };
    if let Ok(size) = win.inner_size() {
        let logical = size.to_logical::<f64>(scale);
        // The position too, in logical pixels like the size, so a display whose
        // scale factor changes does not move the window on the next launch.
        /* **`inner_position`, to pair with `set_position`.** They must be the same
        reference point or restoring drifts: `set_position` places the client
        area, while `outer_position` reports the frame origin, and under this
        window manager those differ by the decoration — a constant (38,59) here.
        Saving the frame origin and restoring it as the client origin subtracted
        that on every launch, and the window walked off the desktop in four
        starts: 300,150 → 262,91 → 224,32 → 186,-27. */
        /* Only where the answer means something: GTK reports (0,0) for every
        Wayland window, and writing that down turns "the platform does not say"
        into a coordinate the next launch would try to honour. Left out, the
        file carries a size and no position, which `load_window_pos` already
        reads as "no opinion". */
        let at = can_place_windows()
            .then(|| win.inner_position().ok())
            .flatten()
            .map(|p| {
                let l = p.to_logical::<f64>(scale);
                (l.x.round() as i32, l.y.round() as i32)
            });
        orchd::store::save_window(&orchd::store::WindowRecord {
            width: logical.width.round() as u32,
            height: logical.height.round() as u32,
            x: at.map(|(x, _)| x),
            y: at.map(|(_, y)| y),
            state: None,
            monitor: monitor_of(&win),
        });
    }
}

/// Let a restart under way start its successor before the process goes.
///
/// **A Quit does not come through `ExitRequested` on macOS.** The menu's ⌘Q and a
/// Quit event from another app both end in AppKit's `terminate:`, which exits the
/// process as soon as this handler returns. With the window hidden and the projects
/// still stopping, a utility that quits apps without windows does exactly that, and
/// the successor was never started. So the restart wins: this blocks the main thread,
/// with nothing on screen to freeze, until it has.
///
/// An ordinary Quit returns at once. The projects stop by themselves when the pipe to
/// this process closes (`child::exit_on_stdin_eof`).
fn finish_restart() {
    if !RESTART.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    // Asked for, but the window had not closed yet: nothing else will do it.
    if !EXITING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        shutdown();
        relaunch();
        return;
    }
    tracing::info!("quit during a restart: waiting for the successor");
    let (tried, wake) = &SUCCESSOR_TRIED;
    let tried = tried.lock().unwrap_or_else(poisoned_is_still_usable);
    let waited = wake.wait_timeout_while(tried, RESTART_PATIENCE, |tried| !*tried);
    if waited.is_ok_and(|(_, timeout)| timeout.timed_out()) {
        tracing::error!("the restart did not finish, quitting without a successor");
    }
}

/// Start our own replacement, and tell it what to wait for.
///
/// Tauri's own `restart` spawns and exits, which cannot work here: `instance::acquire`
/// refuses the moment it finds a live holder pid, so the replacement would come up,
/// read this process as the holder and die with "already running" — leaving nothing
/// at all. So the new process is handed our pid and waits for it. The lock file is
/// left behind by `exit`, which is the documented behaviour and exactly what makes
/// the wait sufficient: `acquire` clears a file whose owner is gone.
fn relaunch() {
    // [`stable_exe`], not the path we are running from. A restart is what applies a
    // self-upgrade, and mise installs each version in its own directory: by the time
    // this runs, the path this process was started from may be the version that was
    // just replaced, or gone. The `latest` symlink beside it is the one that means
    // "the build to run now".
    let into = RESTART_INTO.lock().ok().and_then(|mut slot| slot.take());
    let exe = match into.map_or_else(launcher_target, Ok) {
        Ok(p) => p,
        Err(e) => return tracing::error!("cannot restart, no path to this binary: {e}"),
    };
    // Before the spawn, so a restart that goes wrong names the step it reached.
    tracing::info!("restart: children stopped, starting {}", exe.display());
    let args = handoff_args(std::env::args_os().skip(1), std::process::id());
    match std::process::Command::new(&exe).args(&args).spawn() {
        Ok(child) => tracing::info!(pid = child.id(), "restarting"),
        Err(e) => tracing::error!("could not restart: {e}"),
    }
}

/// The successor's argv: our own, minus `argv[0]`, with **one** handoff pair.
///
/// The stripping is the whole point. This used to be
/// `args_os().skip(1).collect()` plus a push, which **keeps** the pair a previous
/// restart handed us — and [`await_handoff`] reads the *first* occurrence. So the
/// second restart in one app lifetime waited on the already-dead grandparent,
/// returned at once, and then died on the live `flock`: no app left at all, from a
/// path that works perfectly the first time.
///
/// Reading the last occurrence would fix the wait and leave argv growing by a pair
/// per restart, so the old one goes instead. Only the two-token form is handled,
/// because that is the only form this function produces and the only one the reader
/// parses.
fn handoff_args(
    argv: impl IntoIterator<Item = std::ffi::OsString>,
    pid: u32,
) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = Vec::new();
    let mut skip_value = false;
    for a in argv {
        if skip_value {
            skip_value = false;
            continue;
        }
        if a == std::ffi::OsStr::new(WAIT_FOR_PID) {
            skip_value = true;
            continue;
        }
        args.push(a);
    }
    args.push(WAIT_FOR_PID.into());
    args.push(pid.to_string().into());
    args
}

/// The pid in a successor's argv, if it is one.
///
/// Split out of [`await_handoff`] so the pairing with [`handoff_args`] is testable:
/// these two are one protocol, and it was wrong in exactly the place where only one
/// half was ever read.
fn handoff_pid<'a>(args: impl IntoIterator<Item = &'a String>) -> Option<u32> {
    let args: Vec<&String> = args.into_iter().collect();
    args.iter()
        .position(|a| *a == WAIT_FOR_PID)
        .and_then(|i| args.get(i + 1))
        .and_then(|p| p.parse::<u32>().ok())
}

/// Wait for the process we are replacing to go, if we are a replacement.
///
/// Before anything binds a port or takes the lock. Both are held until the old
/// process actually exits, and its sessions are its children — so starting early
/// would mean two daemons and, worse, two agents in one worktree.
fn await_handoff() {
    let args: Vec<String> = std::env::args().collect();
    let Some(pid) = handoff_pid(&args) else {
        return;
    };
    let deadline = std::time::Instant::now() + HANDOFF_TIMEOUT;
    while orchd::pty::pid_alive(pid) {
        if std::time::Instant::now() > deadline {
            tracing::warn!(
                pid,
                "the process being replaced is still running; starting anyway"
            );
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    tracing::info!(pid, "the process being replaced is gone");
}

/// Stop every checkout's daemon before the process goes.
///
/// **Each child takes its own sessions down**, in its own `Server::shutdown`, and
/// that is the only thing that can: `portable-pty` calls `setsid`, so every agent
/// is its own process group and no sweep from here would find them. So this asks,
/// concurrently and on one deadline, and a child that will not go is reported
/// rather than pretended about.
///
/// No runtime needed any more, which is the quiet simplification of the child
/// model: stopping a process is a signal and a wait, not an async teardown of state
/// this process holds.
fn shutdown() {
    let Some(serving) = SERVER
        .get()
        .and_then(|s| s.lock().unwrap_or_else(poisoned_is_still_usable).take())
    else {
        return;
    };
    serving.host.stop_all();
}

/// Nothing to show and no page to show it on, so the OS dialog is the only
/// place left to put an error.
fn fail(app_handle: &AppHandle, message: &str) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

    tracing::error!("{message}");
    app_handle
        .dialog()
        .message(message)
        .kind(MessageDialogKind::Error)
        .title("Orchestrator could not start")
        .blocking_show();
    app_handle.exit(1);
}

/// The daemon's window seam, implemented against Tauri.
struct TauriWindow {
    app: AppHandle,
}

/// Hand the drag to the compositor, refusing it when AppKit is not on a mouse
/// event.
///
/// **This is the one call in the app that can abort the process.** tao's
/// `drag_window` reads `[NSApp currentEvent]` and passes it to
/// `performWindowDragWithEvent:`, which accepts nothing but a mouse event —
/// anything else raises an Objective-C exception, and an uncaught one takes the
/// process, the daemon and every session with it.
///
/// tao does try to substitute a synthetic mouse-down, and **its guard does not
/// fire**: `tao-0.35.3` compares the event type against `0x15`, which is 21, while
/// `NSEventTypeApplicationDefined` is 15. So the substitution is dead code and
/// essentially every call reaches AppKit with whatever event is current. Read from
/// the vendored source, not inferred — and worth knowing before anyone concludes
/// the page-side guard is redundant.
///
/// The page only asks once the pointer has moved, which keeps the request inside a
/// gesture; but the request crosses HTTP, so it can still arrive after the gesture
/// ended. This is the half that closes it: the check and the call happen together,
/// on the main thread, with no queue between them.
///
/// **On the main thread because both halves need it.** `[NSApp currentEvent]` is
/// only meaningful there, and `dispatch` runs on an axum worker — so a check made
/// here and a call made there would be answering about two different moments.
#[cfg(target_os = "macos")]
fn start_dragging(app: &AppHandle, _window: &tauri::WebviewWindow) -> Result<()> {
    let app = app.clone();
    app.clone()
        .run_on_main_thread(move || {
            if !on_a_mouse_event() {
                // Not an error worth a toast: the gesture is simply over, and the
                // press that started it is not owed a window drag any more.
                tracing::debug!("ignoring a window drag: AppKit is not on a mouse event");
                return;
            }
            let Some(w) = app.get_webview_window("main") else {
                return;
            };
            if let Err(e) = w.start_dragging() {
                tracing::warn!("the window drag was refused: {e}");
            }
        })
        .context("asking the main thread for a window drag")
}

#[cfg(not(target_os = "macos"))]
fn start_dragging(_app: &AppHandle, window: &tauri::WebviewWindow) -> Result<()> {
    // No AppKit, no exception: GTK takes the drag from whichever thread asks.
    window.start_dragging().map_err(Into::into)
}

/// Whether the event AppKit is dispatching right now is a mouse event.
///
/// The full list rather than "left button only": a drag can legitimately begin on
/// a dragged or moved event, and `performWindowDragWithEvent:` accepts any of
/// them. What it must never see is a key, a gesture, or one of AppKit's own
/// synthetic types — [`start_dragging`] has what that costs.
///
/// No `unsafe`: `sharedApplication`, `currentEvent` and `type` are all safe in
/// `objc2-app-kit`, so this crate keeps the workspace's `unsafe_code = deny`.
/// `MainThreadMarker::new` answering `None` means we are not on the main thread,
/// where the question has no meaningful answer — so the drag is refused.
#[cfg(target_os = "macos")]
fn on_a_mouse_event() -> bool {
    use objc2_app_kit::{NSApplication, NSEventType};

    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return false;
    };
    let Some(event) = NSApplication::sharedApplication(mtm).currentEvent() else {
        return false;
    };
    let kind = event.r#type();
    kind == NSEventType::LeftMouseDown
        || kind == NSEventType::LeftMouseUp
        || kind == NSEventType::LeftMouseDragged
        || kind == NSEventType::RightMouseDown
        || kind == NSEventType::RightMouseUp
        || kind == NSEventType::RightMouseDragged
        || kind == NSEventType::OtherMouseDown
        || kind == NSEventType::OtherMouseUp
        || kind == NSEventType::OtherMouseDragged
        || kind == NSEventType::MouseMoved
}

/// The height of the page's top row, in points.
///
/// **Two copies of one number, and the other is `.app` in `web/app.css`.** It is
/// here because AppKit centres the traffic lights in a band it sizes itself, and
/// moving them onto this row's centre line needs the row's height in Rust.
/// `mise run page-check` asserts the stylesheet still says 46, and `app-check`
/// asserts the lights ended up at half of it — so the pair cannot drift quietly.
#[cfg(target_os = "macos")]
const TOP_ROW: f64 = 46.0;

/// Put the traffic lights on the centre line of the page's top row (#29).
///
/// **AppKit centres them in its own band, which is 28pt** — measured on macos-14
/// by [`log_titlebar_metrics`], and on the reporter's machine by two screenshots
/// that agree with it. Our row is 46, so they sit 9pt high, and the fix is to move
/// them rather than to shrink the row: the row carries the checkout name, the PR
/// counts and three controls, and 28pt is not enough for them.
///
/// **Re-applied on every resize**, because AppKit lays the titlebar out again
/// whenever the window changes size — including on the way out of full screen,
/// which is a resize like any other.
///
/// **Full screen is left alone.** The lights are AppKit's there, in a band the page
/// draws nothing over, so moving them would put them in the middle of the board.
///
/// The frame is in the superview's coordinates and AppKit's frame views are not
/// flipped, so down is a smaller `y`. That assumption is not load-bearing: the
/// measurement below reads the result back, and `app-check` fails on macos-14 if it
/// is wrong in either direction.
#[cfg(target_os = "macos")]
fn align_traffic_lights() {
    use objc2_app_kit::{NSApplication, NSWindowButton, NSWindowStyleMask};

    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    for window in NSApplication::sharedApplication(mtm).windows().iter() {
        if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
            continue;
        }
        let Some(content) = window.contentView() else {
            continue;
        };
        // `fullSizeContentView`, so the content view is the window and the page's
        // first row starts at its top edge.
        let top = content.frame().size.height;
        for kind in [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ] {
            let Some(button) = window.standardWindowButton(kind) else {
                continue;
            };
            let in_window = button.convertRect_toView(button.bounds(), None);
            let from_top = top - (in_window.origin.y + in_window.size.height / 2.0);
            let delta = TOP_ROW / 2.0 - from_top;
            // Idempotent: a resize fires this again, and a button already on the
            // line must not drift by a rounding error each time.
            if delta.abs() < 0.5 {
                continue;
            }
            let mut origin = button.frame().origin;
            origin.y -= delta;
            button.setFrameOrigin(origin);
        }
    }
}

/// Where AppKit actually put the traffic lights, against the bar the page draws.
///
/// **A measurement, not a fix.** #29 reports the lights sitting above the centre
/// line of the 46px top row (`.app` in `app.css`). Everything that decides this is
/// AppKit's: `TitleBarStyle::Overlay` insets the buttons for a *standard* titlebar
/// height, and that inset is an Apple constant which differs by OS version and
/// again in full screen. None of it can be seen from Linux, and no gate in this
/// repo reads macOS pixels — so the numbers are logged rather than guessed at, and
/// `node tools/app-check.mjs` on macos-14 is what prints them.
///
/// Window coordinates for both, because that is the one frame they can be compared
/// in: a traffic light's `frame` is in the titlebar view's coordinates and the
/// page's rows are in the content view's. AppKit's y grows upward, so the gap from
/// the top of the content view down to the centre of the button is
/// `content.top - button.centre`, and the bar centres its own content at 23.
///
/// No `unsafe`: `windows`, `standardWindowButton`, `convertRect:toView:` and the
/// frame getters are all safe in `objc2-app-kit`, so this crate keeps the
/// workspace's `unsafe_code = deny`.
#[cfg(target_os = "macos")]
fn log_titlebar_metrics() {
    use objc2_app_kit::{NSApplication, NSWindowButton};

    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    /* Every window, not `firstObject`: the order AppKit hands them back in is its
    own, and a panel it opened for itself would answer for the board. Each one says
    its title, so the line names what it measured. */
    let windows = NSApplication::sharedApplication(mtm).windows();
    if windows.is_empty() {
        tracing::info!("titlebar: no window to measure");
        return;
    }
    for window in windows.iter() {
        let Some(close) = window.standardWindowButton(NSWindowButton::CloseButton) else {
            continue;
        };
        // `None` as the destination view is AppKit's spelling of "the window itself".
        let button = close.convertRect_toView(close.bounds(), None);
        let content = window.contentView().map(|v| v.frame());
        let frame = window.frame();
        let layout = window.contentLayoutRect();

        let gap = content.map(|c| {
            let top = c.origin.y + c.size.height;
            top - (button.origin.y + button.size.height / 2.0)
        });
        tracing::info!(
            title = %window.title(),
            button = format!(
                "{:.1},{:.1} {:.1}x{:.1}",
                button.origin.x, button.origin.y, button.size.width, button.size.height
            ),
            content = content
                .map(|c| format!(
                    "{:.1},{:.1} {:.1}x{:.1}",
                    c.origin.x, c.origin.y, c.size.width, c.size.height
                ))
                .unwrap_or_else(|| "none".into()),
            window = format!("{:.1}x{:.1}", frame.size.width, frame.size.height),
            content_layout = format!("{:.1}x{:.1}", layout.size.width, layout.size.height),
            backing = window.backingScaleFactor(),
            full_screen = window
                .styleMask()
                .contains(objc2_app_kit::NSWindowStyleMask::FullScreen),
            // What the fix has to close: the page centres the bar's content at 23.
            top_gap = gap.map(|g| format!("{g:.2}")).unwrap_or_else(|| "?".into()),
            "titlebar: where AppKit put the traffic lights (#29)",
        );
    }
}

/// Raise the native folder dialog and wait for the answer.
///
/// One spelling for the two seams that need it — the first-run page's `pick` and
/// the host's `add a checkout` — because they ask the same question and a second
/// copy is where the title and the path handling drift apart.
///
/// Called from a request thread, never the GTK main thread: the plugin marshals
/// the dialog to the main thread and calls back here, so blocking on the answer is
/// safe and blocking on the main thread would deadlock.
fn pick_folder(app: &AppHandle) -> Option<std::path::PathBuf> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = std::sync::mpsc::channel();
    app.dialog()
        .file()
        .set_title("Choose the main checkout")
        .pick_folder(move |picked| {
            let _ = tx.send(picked);
        });
    match rx.recv() {
        Ok(Some(fp)) => fp.simplified().into_path().ok(),
        _ => None,
    }
}

/// Raise the native file dialog for a project's badge image, in the project.
/// Called from a request thread for the reason [`pick_folder`] gives.
fn pick_image(app: &AppHandle, start: &std::path::Path) -> Option<std::path::PathBuf> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = std::sync::mpsc::channel();
    app.dialog()
        .file()
        .set_title("Choose the project's icon")
        .set_directory(start)
        .add_filter("Image", &["svg", "png", "ico", "webp", "jpg", "jpeg"])
        .pick_file(move |picked| {
            let _ = tx.send(picked);
        });
    match rx.recv() {
        Ok(Some(fp)) => fp.simplified().into_path().ok(),
        _ => None,
    }
}

impl WindowControl for TauriWindow {
    /// The same dialog the first-run page raises, on the same terms: this runs on
    /// an axum blocking thread, and the plugin marshals the dialog to the main
    /// thread and calls back here.
    fn pick_folder(&self) -> Option<std::path::PathBuf> {
        pick_folder(&self.app)
    }

    fn pick_image(&self, start: &std::path::Path) -> Option<std::path::PathBuf> {
        pick_image(&self.app, start)
    }

    #[cfg(target_os = "macos")]
    fn voice_start(&self, dir: &std::path::Path) -> Result<()> {
        voice::start(dir)
    }

    #[cfg(target_os = "macos")]
    fn voice_stop(&self) -> Result<()> {
        voice::stop()
    }

    fn dispatch(&self, cmd: WindowCmd) -> Result<()> {
        let w = self
            .app
            .get_webview_window("main")
            .context("the window is gone")?;

        // Every one of these arrives on an axum worker thread, which is where
        // they belong: tauri-runtime-wry panics outright if `close` is handled
        // on the main thread, and the others post themselves to the event loop
        // regardless of where they are called from.
        match cmd {
            WindowCmd::Minimize => w.minimize()?,
            WindowCmd::ToggleMaximize => {
                if w.is_maximized()? {
                    w.unmaximize()?
                } else {
                    w.maximize()?
                }
            }
            WindowCmd::Close => w.close()?,
            // Closing *is* the restart: the exit path tears the daemon down and
            // takes the sessions with it, and only then is it safe to start the
            // process that will spawn their replacements. So verify there is a
            // binary to come back as *before* committing to the close — a restart
            // that cannot happen must refuse rather than take every live session
            // with it. `relaunch` runs after `shutdown`, too late to change course.
            WindowCmd::Restart => {
                request_restart(&self.app, None);
            }
            WindowCmd::RestartInto(exe) => {
                request_restart(&self.app, Some(exe));
            }
            WindowCmd::StartDrag => start_dragging(&self.app, &w)?,
            WindowCmd::Focus => {
                let _ = w.unminimize();
                w.show()?;
                w.set_focus()?;
            }
            // Only `Window` has this, not `WebviewWindow`, so go through the
            // webview to reach it. macOS never asks: it keeps its decorations,
            // and the underlying call is a no-op there anyway.
            WindowCmd::StartResize(edge) => {
                let webview: &tauri::webview::Webview<_> = w.as_ref();
                webview.window().start_resize_dragging(match edge {
                    ResizeEdge::North => tauri_runtime::ResizeDirection::North,
                    ResizeEdge::NorthEast => tauri_runtime::ResizeDirection::NorthEast,
                    ResizeEdge::East => tauri_runtime::ResizeDirection::East,
                    ResizeEdge::SouthEast => tauri_runtime::ResizeDirection::SouthEast,
                    ResizeEdge::South => tauri_runtime::ResizeDirection::South,
                    ResizeEdge::SouthWest => tauri_runtime::ResizeDirection::SouthWest,
                    ResizeEdge::West => tauri_runtime::ResizeDirection::West,
                    ResizeEdge::NorthWest => tauri_runtime::ResizeDirection::NorthWest,
                })?
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A path is spliced into code the page runs, so the characters that would
    /// end the literal or the line come out escaped.
    #[test]
    fn a_path_cannot_end_its_literal() {
        assert_eq!(super::js_string("/tmp/a.pdf"), r#""/tmp/a.pdf""#);
        assert_eq!(
            super::js_string("/tmp/\"); alert(1); \"\\x\n\u{2028}é"),
            r#""/tmp/\"); alert(1); \"\\x\u000a\u2028é""#
        );
    }
    use std::ffi::OsString;

    /// The window chrome is decided by the platform, once, here.
    ///
    /// Cheap, and it pins a rule a reader can flip without noticing what it costs:
    /// macOS keeps AppKit's real traffic lights over a transparent titlebar, and
    /// everywhere else the window is frameless and the SPA draws its own controls.
    /// Getting it backwards ships either two sets of window buttons or none — the
    /// first of which `page-check` exists partly to catch, on the *page* side.
    #[test]
    fn the_chrome_matches_the_platform() {
        if cfg!(target_os = "macos") {
            assert_eq!(CHROME, Chrome::Overlay);
        } else {
            assert_eq!(CHROME, Chrome::Custom);
        }
    }

    /// The drag guard refuses when it cannot know, which is the whole of its safety.
    ///
    /// **This is the one call in the app that can abort the process.** tao's
    /// `drag_window` hands `[NSApp currentEvent]` to `performWindowDragWithEvent:`,
    /// which accepts nothing but a mouse event — anything else raises an
    /// Objective-C exception, and an uncaught one takes the process, the daemon and
    /// every session with it. `on_a_mouse_event` is what stands in front of that.
    ///
    /// Off the main thread `MainThreadMarker::new` answers `None`, where the
    /// question has no meaningful answer — so the honest result is `false`, and a
    /// change that made it fail *open* (an `unwrap_or(true)`, a dropped early
    /// return) would be invisible until a real user dragged a window at the wrong
    /// moment. A spawned thread rather than the test's own, so the answer does not
    /// depend on what libtest does with its harness threads.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_drag_is_refused_when_appkit_cannot_be_asked() {
        let off_main = std::thread::spawn(on_a_mouse_event).join();
        assert_eq!(off_main.ok(), Some(false), "the guard must fail closed");
    }

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    /// The pair a previous restart left behind is replaced, not appended to.
    ///
    /// The bug this pins: the successor reads the **first** `--wait-for-pid`, so a
    /// kept pair means the second restart waits on the grandparent, which is
    /// already dead — it starts at once and dies on the lock the parent still
    /// holds.
    #[test]
    fn a_second_restart_waits_for_the_parent_and_not_the_grandparent() {
        let first = handoff_args(os(&["--main", "/repo"]), 111);
        assert_eq!(first, os(&["--main", "/repo", "--wait-for-pid", "111"]));

        let second = handoff_args(first, 222);
        assert_eq!(second, os(&["--main", "/repo", "--wait-for-pid", "222"]));
        assert_eq!(
            second.iter().filter(|a| *a == "--wait-for-pid").count(),
            1,
            "argv grew a pair per restart"
        );

        let read: Vec<String> = second
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            handoff_pid(&read),
            Some(222),
            "the reader took the stale pid"
        );
    }

    /// Everything else the app was started with survives a restart, which is why
    /// the argv is rebuilt rather than replaced.
    #[test]
    fn a_restart_keeps_the_arguments_it_was_started_with() {
        let args = handoff_args(
            os(&["--main", "/repo", "--wait-for-pid", "9", "--flag"]),
            42,
        );
        assert_eq!(
            args,
            os(&["--main", "/repo", "--flag", "--wait-for-pid", "42"])
        );
    }

    /// A plain launch is not a handoff, and must not wait for anything.
    #[test]
    fn an_ordinary_launch_has_no_pid_to_wait_for() {
        let plain: Vec<String> = ["orchestrator-desktop", "--main", "/repo"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(handoff_pid(&plain), None);
        // A flag with nothing after it is a malformed argv, not a pid of 0.
        let truncated: Vec<String> = ["x", "--wait-for-pid"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(handoff_pid(&truncated), None);
    }
}
