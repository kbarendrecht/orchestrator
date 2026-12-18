//! `orch new --project`: a session in one checkout starting one in another.
//!
//! An integration test because the route spans three processes: the caller's
//! daemon asks its person, then reads the host's checkout list and calls the other
//! daemon. The agent is a shim on `PATH`, as in `host_stops_sessions.rs`, and it
//! writes down the environment it was started with, which is how the test learns
//! the calling session's ask token, the way an `orch` call would have it.
//!
//! Its own file because `ORCHD_CONFIG_DIR` is process-global.
// A test binary, so a panic is how a failure is reported. `clippy.toml`'s
// `allow-*-in-tests` covers `#[test]` functions and `#[cfg(test)]` modules, and
// the helpers in an integration crate are neither.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};

mod common;
use common::{post_json, scratch_repo, scratch_root, until};

/// The route an agent calls, on its ask token and with no Origin, as `orch` sends it.
fn spawn_as(port: u16, session: &str, ask_token: &str, body: &str) -> serde_json::Value {
    let out = std::process::Command::new("curl")
        .args([
            "-sS",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "-H",
            &format!("x-orch-ask: {ask_token}"),
            "--data-binary",
            body,
            &format!("http://127.0.0.1:{port}/api/session/{session}/spawn"),
        ])
        .output()
        .expect("curl ran");
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&out.stdout)))
}

/// A checkout whose daemon runs the shim rather than whatever `claude` mise pins:
/// see `host_stops_sessions.rs` on `env_source`.
fn checkout(root: &Path, name: &str) -> PathBuf {
    let dir = scratch_repo(root, name, Some(&format!("o/{name}")));
    let state = orchd_serve::host::checkout_dir(&dir).unwrap();
    std::fs::write(
        state.join("config.json"),
        format!(
            r#"{{"main_checkout":{:?},"repo":"o/{name}","auto_resume":false,"env_source":"none"}}"#,
            dir.to_string_lossy()
        ),
    )
    .unwrap();
    dir
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_starts_one_in_another_project_only_after_a_yes() {
    let root = scratch_root("elsewhere");
    let cfg = root.join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    std::env::set_var("ORCHD_CONFIG_DIR", &cfg);

    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let started = bin.join("started");
    std::fs::write(
        bin.join("claude"),
        format!(
            "#!/bin/sh\necho \"$ORCH_SESSION_ID $ORCH_ASK_TOKEN $PWD\" >> {}\nwhile :; do sleep 1; done\n",
            started.display()
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    std::env::set_var(
        "PATH",
        format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        ),
    );

    let one = checkout(&root, "one");
    let two = checkout(&root, "two");

    let serving = orchd_serve::host::serve("host-token".into(), 0, orchd::window::Chrome::None)
        .await
        .expect("the host bound a port");
    let host = serving.host.clone();
    let base = format!("http://127.0.0.1:{}", host.port);
    let exe = Path::new(env!("CARGO_BIN_EXE_orchd"));
    host.open_checkout_with(exe, &one, false).unwrap();
    host.open_checkout_with(exe, &two, false).unwrap();
    let rows = host.checkouts();
    let row = |dir: &Path| {
        rows.iter()
            .find(|c| Path::new(&c.path) == dir)
            .unwrap()
            .clone()
    };
    let (a, b) = (row(&one), row(&two));
    assert_eq!(b.name, "two");

    // The caller: a session in `one`, as the page starts it.
    let (code, body) = post_json(
        &format!("http://127.0.0.1:{}/api/session", a.port),
        &base,
        &a.token,
        r#"{"workspace":"main"}"#,
    );
    assert_eq!(code, 200, "{body}");
    let (me, ask_token) = until("the caller to start", || {
        let lines = std::fs::read_to_string(&started).ok()?;
        let line = lines.lines().next()?.to_string();
        let mut words = line.split(' ');
        Some((words.next()?.to_string(), words.next()?.to_string()))
    });

    // An unknown name is refused, and nothing is asked.
    let v = spawn_as(a.port, &me, &ask_token, r#"{"project":"three"}"#);
    let why = v["error"].as_str().unwrap_or_default();
    assert!(
        why.contains("unknown project three") && why.contains("two"),
        "{v}"
    );

    // A real one asks first, and starts nothing yet.
    let ask_body = r#"{"project":"two","workspace":"main","prompt":"fix the skill"}"#;
    let v = spawn_as(a.port, &me, &ask_token, ask_body);
    assert_eq!(v["asked"], true, "{v}");
    let ask = v["ask"].as_str().unwrap().to_string();
    assert_eq!(
        std::fs::read_to_string(&started).unwrap().lines().count(),
        1,
        "a session started before the yes"
    );

    // The yes, from the page, on the caller's own daemon.
    let (code, body) = post_json(
        &format!("http://127.0.0.1:{}/api/session/{me}/answer", a.port),
        &base,
        &a.token,
        &serde_json::json!({ "ask": ask, "answer": orchd::api::APPROVE }).to_string(),
    );
    assert_eq!(code, 200, "{body}");

    // The same call again spends it, and the session lands in `two`'s main.
    let v = spawn_as(a.port, &me, &ask_token, ask_body);
    assert_eq!(v["project"], "two", "{v}");
    assert_eq!(v["workspace"], "main", "{v}");
    assert_eq!(Path::new(v["path"].as_str().unwrap()), two.as_path(), "{v}");
    let spawned = v["session"].as_str().unwrap().to_string();
    until("the spawn to start in two", || {
        std::fs::read_to_string(&started)
            .ok()?
            .lines()
            .any(|l| l.starts_with(&spawned) && l.ends_with(&*two.to_string_lossy()))
            .then_some(())
    });

    // One yes is one spawn: asking again is a new question.
    let v = spawn_as(a.port, &me, &ask_token, ask_body);
    assert!(
        v["asked"] == true || v["error"].as_str().is_some(),
        "a second spawn went through on the first yes: {v}"
    );

    for dir in [&one, &two] {
        let host = host.clone();
        let dir = dir.clone();
        tokio::task::spawn_blocking(move || host.close_checkout(&dir))
            .await
            .unwrap();
    }
    let _ = std::fs::remove_dir_all(&root);
}
