//! The daemon's library: everything it knows, and nothing about serving it.
//!
//! **The server moved to `orchd-serve`** — `start`, the router, the pollers and
//! the four modules that answer HTTP — so this crate is what that one assembles.
//! `docs/crate-split.md` has the plan and what each step cost.
//!
//! What is left here is one crate only because steps 3 and 4 have not happened:
//! `config`, the forge and the patch machinery are a layer below the runtime
//! core, and the graph says they can be split whenever somebody wants to.

// The primitives, at the paths they have always had. `crate::git::…` and the
// rest resolve through these, so moving them into `orchd-base` cost no call site
// a rename — and `cargo` now refuses an import from `orchd-base` back up here,
// which is the whole point of the move.
pub use orchd_base::{
    atomic, child, edit, git, guard, headroom, install, osc, proc, pty, screen, secret, timing,
    window,
};

// The checkout layer, at the paths it always had, for the same reason: moving it
// into `orchd-repo` cost no call site a rename, and `cargo` now refuses an import
// from there back up here.
pub use orchd_repo::{
    agent, agy, chapters, codex, config, diff, env_source, forge, instance, launch, logging,
    machine, migrate, overlap, patch, reviews, search, skills, structure, symbols, tracker, usage,
};

pub mod api;
pub mod bank;
pub mod carry;
pub mod elsewhere;
pub mod fix_pr;
pub mod health;
pub mod lifecycle;
pub mod locate;
pub mod managed;
pub mod model;
pub mod names;
pub mod preview;
pub mod push;
pub mod queue;
pub mod refine;
pub mod relocate;
pub mod restack;
pub mod restart;
pub mod review_api;
pub mod review_tab;
pub mod review_tab_api;
pub mod sender;
pub mod sleep;
pub mod spare;
pub mod spawn;
pub mod state;
pub mod store;
// Behind a feature, not `#[cfg(test)]`: `orchd-serve`'s tests build this crate as
// an ordinary dependency and cannot see a `cfg(test)` module.
#[cfg(any(test, feature = "test-util"))]
pub mod testutil;
pub mod thread;
pub mod triage;
pub mod trigger;
pub mod trigger_api;
mod trigger_date;
pub mod trigger_look;
pub mod trigger_reviews;
pub mod trigger_run;
pub mod update;
pub mod worktree;

use std::sync::Arc;

use state::AppState;

/// The repository this daemon polls, `owner/name`.
///
/// `pub` because the host refuses a second checkout on exactly this value, and the
/// child reports it on its ready line — the daemon is the only thing that knows it,
/// since it needs this checkout's own `upstream_remote` and `repo`.
pub fn resolve_repo(app: &Arc<AppState>) -> Option<(String, String)> {
    // The ladder itself is `forge::upstream_repo`, and the reason it is there rather
    // than here is written on it: three readers of this rule used to disagree.
    forge::upstream_repo(
        &app.cfg.main_checkout,
        &app.cfg.upstream_remote,
        app.cfg.repo.as_deref(),
    )
}

// ---------------------------------------------------------------------------
// The SPA is served by the host, not from here.
//
// `index`, the asset routes and the window commands moved to [`crate::host`]
// when the page stopped being a daemon's business: a daemon manages one checkout,
// and there is one page over all of them. The `include_str!` tables went with
// them, so adding a JS module is still a Rust change — the line to add is now in
// `host::module`.
// ---------------------------------------------------------------------------
