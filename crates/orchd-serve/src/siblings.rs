//! The other open projects, as one checkout's daemon sees them: read-only.
//!
//! A message to a session asleep in another project has to find that project's
//! daemon, and a child daemon has no channel to its siblings. So this reads what
//! they and the host already keep on disk, through the types that write it:
//! [`HostFile`] for which projects are open, [`SessionRecord`](orchd::store::SessionRecord)'s field names for
//! who sleeps, and [`port_of_settings`] for where each daemon listens. It
//! writes nothing and sets nothing aside: a file that will not read is a project
//! left out, never a repair of somebody else's state.

use crate::host::HostFile;
use std::path::{Path, PathBuf};

/// Which sessions sleep in each *other* open project: the project's folder name,
/// and each sleeper as `ListAgents` would name it without its suffix — its
/// worktree, or the folder name for one in main.
///
/// For the line `ListAgents` gets: a sleeping session has no process, so Claude
/// Code's own list cannot show it, and this daemon only knows its own.
/// Blocking: call it off the runtime.
pub fn asleep(own: &Path) -> Vec<(String, Vec<String>)> {
    host_dir()
        .map(|h| asleep_under(&h, own))
        .unwrap_or_default()
}

/// Each other open project's daemon port, read off the hook settings it wrote.
/// For waking a sleeper over there. Blocking: call it off the runtime.
pub fn ports(own: &Path) -> Vec<(String, u16)> {
    host_dir().map(|h| ports_under(&h, own)).unwrap_or_default()
}

/// Where every hook URL a daemon writes points: loopback, then the port.
/// `hooks::write_settings` builds its URLs from this, and [`port_of_settings`]
/// reads them back, so the shape has one owner.
pub const HOOK_ORIGIN: &str = "http://127.0.0.1:";

/// The port a daemon's hook settings name. `hooks`' own test reads it back off
/// a real `write_settings`, so the two cannot drift.
pub fn port_of_settings(raw: &str) -> Option<u16> {
    let rest = raw.split(HOOK_ORIGIN).nth(1)?;
    rest.split('/').next()?.parse().ok()
}

fn host_dir() -> Option<PathBuf> {
    let here = orchd::config::Config::config_dir().ok()?;
    Some(orchd::instance::host_config_dir(&here))
}

/// The other open projects, each with its folder name and its state directory.
fn other_projects(host: &Path, own: &Path) -> Vec<(String, PathBuf)> {
    let Some(file) = std::fs::read_to_string(host.join("host.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<HostFile>(&raw).ok())
    else {
        return Vec::new();
    };
    file.checkouts
        .into_iter()
        .map(PathBuf::from)
        .filter(|c| c != own)
        .filter_map(|c| {
            let name = c.file_name()?.to_string_lossy().into_owned();
            let dir = host
                .join("checkouts")
                .join(orchd::instance::checkout_key(&c));
            Some((name, dir))
        })
        .collect()
}

/// The two fields of a [`SessionRecord`](orchd::store::SessionRecord) this needs, under the names that type
/// writes. A whole record is not parsed, so one this build cannot read does not
/// hide every sleeper beside it; the test below writes a real record, so a
/// rename on the record fails there rather than here, silently.
#[derive(serde::Deserialize)]
struct Sleeper {
    #[serde(default)]
    asleep: bool,
    #[serde(default)]
    workspace: String,
}

fn asleep_under(host: &Path, own: &Path) -> Vec<(String, Vec<String>)> {
    other_projects(host, own)
        .into_iter()
        .filter_map(|(project, dir)| {
            let raw = std::fs::read_to_string(dir.join("sessions.json")).ok()?;
            let records: Vec<Sleeper> = serde_json::from_str(&raw).ok()?;
            let names: Vec<String> = records
                .into_iter()
                .filter(|r| r.asleep && !r.workspace.is_empty())
                .map(|r| {
                    if r.workspace == "main" {
                        project.clone()
                    } else {
                        r.workspace
                    }
                })
                .collect();
            (!names.is_empty()).then_some((project, names))
        })
        .collect()
}

fn ports_under(host: &Path, own: &Path) -> Vec<(String, u16)> {
    other_projects(host, own)
        .into_iter()
        .filter_map(|(project, dir)| {
            let raw = std::fs::read_to_string(dir.join("hooks.json")).ok()?;
            Some((project, port_of_settings(&raw)?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use orchd::store::SessionRecord;

    fn record(workspace: &str, asleep: bool) -> SessionRecord {
        let mut s = orchd::model::Session::new(
            uuid::Uuid::new_v4(),
            workspace.to_string(),
            PathBuf::from("/w"),
            None,
        );
        s.asleep = asleep;
        SessionRecord::of(&s)
    }

    /// Written as the other daemons write them, so a renamed field on
    /// `SessionRecord` or a changed hook URL fails here.
    #[test]
    fn other_projects_sleepers_and_ports_come_from_what_they_wrote() {
        let host = std::env::temp_dir().join(format!("orchd-sleepers-{}", uuid::Uuid::new_v4()));
        let (own, other, quiet, closed) = (
            Path::new("/w/orchestrator"),
            Path::new("/w/scienta"),
            Path::new("/w/werkenbij"),
            Path::new("/w/old"),
        );
        let dir_of = |checkout: &Path| {
            let dir = host
                .join("checkouts")
                .join(orchd::instance::checkout_key(checkout));
            std::fs::create_dir_all(&dir).unwrap();
            dir
        };
        let write = |checkout: &Path, records: &[SessionRecord]| {
            std::fs::write(
                dir_of(checkout).join("sessions.json"),
                serde_json::to_string(records).unwrap(),
            )
            .unwrap();
        };
        write(own, &[record("w", true)]);
        write(
            other,
            &[
                record("dense", true),
                record("main", true),
                record("x", false),
            ],
        );
        write(quiet, &[record("q", false)]);
        write(closed, &[record("c", true)]);
        let file = HostFile {
            checkouts: ["/w/orchestrator", "/w/scienta", "/w/werkenbij"]
                .map(String::from)
                .to_vec(),
            ..serde_json::from_str("{}").unwrap()
        };
        std::fs::write(
            host.join("host.json"),
            serde_json::to_string(&file).unwrap(),
        )
        .unwrap();

        assert_eq!(
            asleep_under(&host, own),
            vec![(
                "scienta".to_string(),
                vec!["dense".to_string(), "scienta".to_string()]
            )],
            "a sleeper in main goes by the project's folder name"
        );

        std::fs::write(
            dir_of(other).join("hooks.json"),
            format!(r#"{{"hooks":{{"Stop":[{{"hooks":[{{"url":"{HOOK_ORIGIN}41749/hooks/stop"}}]}}]}}}}"#),
        )
        .unwrap();
        assert_eq!(
            ports_under(&host, own),
            vec![("scienta".to_string(), 41749)]
        );
        let _ = std::fs::remove_dir_all(&host);
    }
}
