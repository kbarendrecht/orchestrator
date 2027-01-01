//! `orch new --project`: a session starting a session in another checkout of the
//! same host.
//!
//! **The caller's daemon does the asking and the forwarding.** The question has to
//! sit on the caller's own session, because that is the row the person is looking
//! at and the socket the page answers on; the other checkout's daemon never draws
//! anything. After the yes, this daemon learns the other one's port and token from
//! the host's checkout list and calls its app-token spawn route, the way the page
//! would. A child knows nothing about its siblings otherwise (`child.rs`), and a
//! daemon nobody hosts has no siblings at all, so it refuses.

use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

/// Long enough for a worktree cut with no spare to claim, which is seconds.
const SPAWN_SECS: u64 = 60;
const LIST_SECS: u64 = 5;

/// Another checkout's daemon, as the host lists it.
#[derive(Debug, Clone, Deserialize)]
pub struct Checkout {
    pub path: String,
    pub name: String,
    pub port: u16,
    pub token: String,
    pub live: bool,
}

/// What the other daemon's `/api/spawn` takes: the caller's spawn, plus the
/// caller's agent, which that daemon has no session to read it from. The host sends it
/// for a phone too, with `from`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forwarded {
    /// Absent means the one a plain `+` starts.
    #[serde(default)]
    pub agent: Option<crate::agent::Agent>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// The device the prompt was written on ([`crate::sender`]).
    #[serde(default)]
    pub from: Option<String>,
}

/// The checkout called `name`, or `None` when it is this daemon's own.
///
/// Asked of the host every time rather than remembered, because a restarted
/// daemon mints a new token and a cached one would be refused.
pub async fn find(host_origin: Option<&str>, own: &Path, name: &str) -> Result<Option<Checkout>> {
    let Some(host) = host_origin.map(str::to_owned) else {
        bail!(
            "this daemon runs without the app, so it has no other projects to start a session in"
        );
    };
    let checkouts = crate::proc::run_blocking("listing the host's checkouts", move || {
        let argv: Vec<String> = ["curl", "-sS", "--connect-timeout", "1", "-m"]
            .iter()
            .map(|a| a.to_string())
            .chain([LIST_SECS.to_string(), format!("{host}/api/host/checkouts")])
            .collect();
        let out = crate::proc::run_bounded(Path::new("/"), LIST_SECS + 1, &argv, "host checkouts")?;
        let v: serde_json::Value = serde_json::from_slice(&out.stdout)
            .context("the host answered something other than JSON")?;
        let list: Vec<Checkout> = serde_json::from_value(v["checkouts"].clone())
            .context("the host's checkout list did not parse")?;
        anyhow::Ok(list)
    })
    .await??;
    let own = own.to_string_lossy();
    let Some(found) = checkouts.iter().find(|c| c.name == name) else {
        let mut names: Vec<&str> = checkouts.iter().map(|c| c.name.as_str()).collect();
        names.sort_unstable();
        bail!("unknown project {name} — open ones: {}", names.join(", "));
    };
    if found.path == own {
        return Ok(None);
    }
    if !found.live {
        bail!("project {name} is open but its daemon is down; reopen it in the app first");
    }
    Ok(Some(found.clone()))
}

/// Start the session in `to`. Answers what that daemon answered, which names the
/// session, its workspace and its path there.
pub async fn spawn(to: Checkout, body: Forwarded) -> Result<serde_json::Value> {
    let project = to.name.clone();
    let v = crate::proc::run_blocking("spawning in another project", move || {
        let argv: Vec<String> = [
            "curl",
            "-sS",
            "--connect-timeout",
            "1",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "-H",
        ]
        .iter()
        .map(|a| a.to_string())
        .chain([
            format!("x-orch-token: {}", to.token),
            "-m".into(),
            SPAWN_SECS.to_string(),
            "--data-binary".into(),
            serde_json::to_string(&body)?,
            format!("http://127.0.0.1:{}/api/spawn", to.port),
        ])
        .collect();
        let out =
            crate::proc::run_bounded(Path::new("/"), SPAWN_SECS + 1, &argv, "spawn elsewhere")?;
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).with_context(|| {
            format!(
                "{} answered something other than JSON: {}",
                to.name,
                String::from_utf8_lossy(&out.stdout).trim()
            )
        })?;
        anyhow::Ok(v)
    })
    .await??;
    if let Some(why) = v.get("error").and_then(|e| e.as_str()) {
        return Err(anyhow!("{project}: {why}"));
    }
    Ok(v)
}
