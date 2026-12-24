//! Opening a project with `mise` picked gives mise a Claude Code version when it has
//! none there, and leaves a machine that has one alone.
//!
//! Its own file for `ORCHD_CONFIG_DIR` and `PATH`, both process-global. **The `mise`
//! here is a fake, first on the PATH**: the command under test edits the machine's
//! global mise config.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
use common::{daemon_on_path, post_json as post, scratch_repo, scratch_root};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;

fn script(at: &Path, body: &str) {
    std::fs::write(at, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn opening_with_mise_picked_gives_it_a_claude_when_it_has_none() {
    let root = scratch_root("mise-agent");
    let (bin, shims, install) = (root.join("bin"), root.join("shims"), root.join("install"));
    for d in [&bin, &shims, &install] {
        std::fs::create_dir_all(d).unwrap();
    }
    let used = root.join("used");
    script(&install.join("claude"), "exit 0");
    // `use` records its arguments, and from then on `env` puts the install in front,
    // as mise does for a tool that has a version.
    script(
        &bin.join("mise"),
        &format!(
            r#"case "$1" in
  use) echo "$*" >> "{used}" ;;
  env) p="{shims}:/usr/bin:/bin"
       [ -f "{used}" ] && p="{install}:$p"
       printf '{{"PATH":"%s"}}' "$p" ;;
  *) exit 1 ;;
esac"#,
            used = used.display(),
            shims = shims.display(),
            install = install.display(),
        ),
    );
    symlink(bin.join("mise"), shims.join("claude")).unwrap();

    daemon_on_path(env!("CARGO_BIN_EXE_orchd"));
    let path = std::env::var("PATH").unwrap();
    std::env::set_var("PATH", format!("{}:{path}", bin.display()));
    let cfg = root.join("config");
    std::fs::create_dir_all(&cfg).unwrap();
    std::env::set_var("ORCHD_CONFIG_DIR", &cfg);

    let serving = orchd_serve::host::serve("host-token".into(), 0, orchd::window::Chrome::None)
        .await
        .expect("the host bound a port");
    let host = serving.host.clone();
    let base = format!("http://127.0.0.1:{}", host.port);
    let detect = |repo: &Path| {
        let (code, found) = post(
            &format!("{base}/api/host/detect"),
            &base,
            &host.token,
            &format!(r#"{{"path":{repo:?}}}"#),
        );
        assert_eq!(code, 200, "detect refused a checkout: {found}");
        found["mise_setup"].clone()
    };
    let open = |repo: &Path, env: &str| {
        let (code, body) = post(
            &format!("{base}/api/host/checkout"),
            &base,
            &host.token,
            &format!(r#"{{"path":{repo:?},"settings":{{"path":{repo:?},"env_source":"{env}"}}}}"#),
        );
        assert_eq!(code, 200, "the open was refused: {body}");
    };

    let command = "mise use -g claude-code@latest";
    let other = scratch_repo(&root, "other", None);
    assert_eq!(detect(&other), command, "the page has to be able to say so");
    open(&other, "none");
    assert!(
        !used.exists(),
        "mise was not picked, so its config is not ours"
    );

    let repo = scratch_repo(&root, "repo", None);
    open(&repo, "mise");
    let ran = || std::fs::read_to_string(&used).unwrap();
    assert_eq!(ran(), "use -g claude-code@latest\n");

    let third = scratch_repo(&root, "third", None);
    assert!(detect(&third).is_null(), "it has a version now");
    open(&third, "mise");
    assert_eq!(ran(), "use -g claude-code@latest\n", "and it ran once");

    for repo in [&other, &repo, &third] {
        host.close_checkout(repo);
    }
    let _ = std::fs::remove_dir_all(&root);
}
