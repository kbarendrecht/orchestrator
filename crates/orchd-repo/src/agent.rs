//! Which coding agent a session runs, and how each one is started.
//!
//! **A closed set, so an enum and not a trait.** Every difference between them
//! is a fact about a program somebody else ships, and a `match` per fact keeps
//! each one next to its twins, where the next agent has to answer it too.
//! What is the same for all stays where it was: the pty, the state machine, the
//! hook routes. The hooks are the one place the two meet halfway: Codex adopted
//! Claude Code's payloads and its `PreToolUse` answer, so one set of handlers
//! serves both and only the delivery differs. Antigravity has payloads of its own.
//!
//! The daemon's session id is its own. For Claude Code it is also the agent's,
//! because `--session-id` lets the daemon choose, until `/clear` moves the pane to
//! a conversation of Claude Code's choosing; Codex picks its own UUIDv7 and has
//! no flag to take one. Either way the agent's id is learned from a hook and kept
//! beside the daemon's (`Session::agent_session_id`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(
    any(test, feature = "test-util"),
    derive(ts_rs::TS),
    ts(export, export_to = "repo.d.ts")
)]
pub enum Agent {
    /// The default, so a record written before there was a choice reads as what
    /// it always was.
    #[default]
    Claude,
    Codex,
    /// Antigravity's CLI, called what its binary is.
    Agy,
}

/// The model and effort a session was asked to run on, `None` for the agent's
/// own default.
///
/// **On the record, because neither agent keeps it across a resume.** Claude
/// Code's `--resume` comes back on the configured model, so a spawn asked for
/// `haiku` would silently be the default after the next restart.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl Launch {
    /// Why `agent` would refuse this, checked before the spawn.
    ///
    /// A value the agent rejects ends the session the moment it starts, and a
    /// spawn reports only that the pty came up, so a bad effort would be a session
    /// that died with nobody told. The model is not a closed set (an alias, a full
    /// name, a provider's own), so it is held to the characters a model name uses,
    /// and a leading dash is refused so it can never read as a flag.
    pub fn check(&self, agent: Agent) -> Result<(), String> {
        if let Some(m) = &self.model {
            let fine = |c: char| c.is_ascii_alphanumeric() || "._-:/@[]".contains(c);
            if m.is_empty() || m.starts_with('-') || m.len() > 100 || !m.chars().all(fine) {
                return Err(format!("{m:?} is not a model name"));
            }
        }
        if let Some(e) = &self.effort {
            let known = agent.efforts();
            if !known.contains(&e.as_str()) {
                return Err(format!(
                    "{agent} takes an effort of {}, not {e:?}",
                    known.join(", ")
                ));
            }
        }
        Ok(())
    }
}

/// What a spawn continues, in the agent's own ids.
#[derive(Debug, Clone, Copy)]
pub enum Start<'a> {
    New,
    Resume(&'a str),
    Fork(&'a str),
}

impl Agent {
    /// In the order a menu lists them.
    pub const ALL: [Agent; 3] = [Agent::Claude, Agent::Codex, Agent::Agy];

    /// The binary, as a `PATH` lookup. The e2e fakes rely on that: each stands in
    /// for its agent by being first on the `PATH` under this name.
    pub fn program(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Agy => "agy",
        }
    }

    /// Whether the first hook waits for a prompt.
    ///
    /// Claude Code fires `SessionStart` once its prompt box is up, and the daemon
    /// types the line then: `initialUserMessage` is honoured only headless. Codex
    /// fires `SessionStart` inside the first turn instead (measured on 0.162.1,
    /// nothing fired until a prompt was sent), so two things follow: a first
    /// prompt known at spawn goes on the command line, which both `codex [PROMPT]`
    /// and `codex resume <id> [PROMPT]` submit on arrival, and readiness is read
    /// off the pty rather than off a hook. Antigravity is the same, with its first
    /// prompt behind a flag.
    pub fn hooks_wait_for_a_prompt(self) -> bool {
        matches!(self, Agent::Codex | Agent::Agy)
    }

    /// Whether the agent picks its conversation's id itself.
    ///
    /// Claude Code takes the daemon's (`--session-id`) and finds its transcript
    /// from it. Codex picks its own and takes none, so the daemon learns the id and
    /// the rollout from the first hook that carries them, and has to carry both
    /// itself until then. Antigravity is as Codex here.
    pub fn names_its_own_session(self) -> bool {
        matches!(self, Agent::Codex | Agent::Agy)
    }

    /// Whether the agent says it waits on you in the terminal title rather than in a
    /// hook ([`crate::agy::WaitTitle`]).
    pub fn waits_in_its_title(self) -> bool {
        matches!(self, Agent::Agy)
    }

    /// Whether a conversation can be continued in another folder than its own.
    ///
    /// Antigravity's cannot: a resume started in another worktree goes on working in
    /// the first one, and says nothing about it. So its session stays where it is,
    /// and whatever would move one is refused
    /// (`Session::may_continue_in`).
    pub fn resumes_anywhere(self) -> bool {
        !matches!(self, Agent::Agy)
    }

    /// Whether the daemon can start a fork of a conversation. Antigravity has one
    /// only as a command typed in its pane.
    pub fn can_fork(self) -> bool {
        !matches!(self, Agent::Agy)
    }

    /// Whether a turn that fails says so only in the transcript.
    ///
    /// Claude Code fires `StopFailure`. Codex fires nothing at all: measured on
    /// 0.162.1, a turn that gave up on a 401 after five reconnects sent no `Stop`
    /// and no other hook, so the rail went on reading `Working` until the next
    /// prompt. The rollout does record it, as a `task_complete` carrying an
    /// `error`, so for this agent the daemon watches the rollout for the end of
    /// each turn (`hooks::watch_turn_end`).
    pub fn fails_a_turn_silently(self) -> bool {
        matches!(self, Agent::Codex)
    }

    /// Whether the daemon can open the agent's own rewind picker, by typing two
    /// escapes at its prompt (`api::rewind_session`).
    ///
    /// Claude Code's alone: the gesture, its timing and the states where it means
    /// something else were measured in Claude Code's binary, and the bytes are
    /// written into the pane blind. In another agent two escapes at the prompt are
    /// whatever that agent makes of them, so the row does not offer it.
    pub fn can_rewind(self) -> bool {
        matches!(self, Agent::Claude)
    }

    /// Whether the option's number, alone, answers the agent's own question.
    ///
    /// Claude Code's alone, for the reason above: neither of the others' menus has been
    /// measured.
    pub fn answers_by_number(self) -> bool {
        matches!(self, Agent::Claude)
    }

    /// The line that runs one of the daemon's skills with `args`.
    ///
    /// Claude Code namespaces a plugin's skills, so it is the slash command. Codex
    /// refuses a slash command it does not know, and reaches a skill the daemon
    /// carries only through the instructions that name it, which read this same
    /// form.
    pub fn skill_line(self, skill: &str, args: &str) -> String {
        let line = match self {
            Agent::Claude => format!("/orchd:{skill}"),
            Agent::Codex | Agent::Agy => format!("orchd:{skill}"),
        };
        if args.is_empty() {
            line
        } else {
            format!("{line} {args}")
        }
    }

    /// The interactive argv: the program, how it continues, the per-process
    /// `flags`, and the first prompt when [`Self::hooks_wait_for_a_prompt`].
    ///
    /// `id` is the daemon's id, which Claude Code is told to use; Codex ignores it.
    /// The effort levels each agent accepts. Claude Code's from `claude --help` and
    /// Antigravity's from `agy --help`; Codex's are its `model_reasoning_effort` values.
    pub fn efforts(self) -> &'static [&'static str] {
        match self {
            Agent::Claude => &["low", "medium", "high", "xhigh", "max"],
            Agent::Codex => &["minimal", "low", "medium", "high", "xhigh"],
            Agent::Agy => &["none", "low", "medium", "high", "xhigh", "max"],
        }
    }

    /// The flags that put a session on `launch`'s model and effort.
    ///
    /// Codex has no effort flag, so it is a config override, quoted as a TOML
    /// string: `-c` parses its value as TOML first.
    pub fn launch_flags(self, launch: &Launch) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(m) = &launch.model {
            out.extend([
                match self {
                    Agent::Claude | Agent::Agy => "--model",
                    Agent::Codex => "-m",
                }
                .to_string(),
                m.clone(),
            ]);
        }
        if let Some(e) = &launch.effort {
            match self {
                Agent::Claude | Agent::Agy => out.extend(["--effort".to_string(), e.clone()]),
                Agent::Codex => {
                    out.extend(["-c".to_string(), format!("model_reasoning_effort=\"{e}\"")])
                }
            }
        }
        out
    }

    pub fn argv(
        self,
        id: uuid::Uuid,
        start: Start<'_>,
        flags: Vec<String>,
        prompt: Option<&str>,
    ) -> Vec<String> {
        let mut cmd = vec![self.program().to_string()];
        match self {
            Agent::Claude => {
                // `--resume` already decides the id; a fork does not, and
                // `--session-id` is honoured alongside `--fork-session`, so the
                // daemon's id and Claude's stay one value there too.
                match start {
                    Start::New => cmd.extend(["--session-id".into(), id.to_string()]),
                    Start::Resume(prev) => cmd.extend(["--resume".into(), prev.to_string()]),
                    Start::Fork(prev) => cmd.extend([
                        "--session-id".into(),
                        id.to_string(),
                        "--resume".into(),
                        prev.to_string(),
                        "--fork-session".into(),
                    ]),
                }
                cmd.extend(flags);
            }
            Agent::Codex => {
                let prev = match start {
                    Start::New => None,
                    Start::Resume(prev) => Some(("resume", prev)),
                    Start::Fork(prev) => Some(("fork", prev)),
                };
                if let Some((verb, _)) = prev {
                    cmd.push(verb.to_string());
                }
                cmd.extend(flags);
                // Positionals behind `--`, so a prompt that starts with a dash is a
                // prompt and not an option.
                let rest: Vec<&str> = prev.map(|(_, p)| p).into_iter().chain(prompt).collect();
                if !rest.is_empty() {
                    cmd.push("--".to_string());
                    cmd.extend(rest.into_iter().map(str::to_string));
                }
            }
            Agent::Agy => {
                cmd.extend(flags);
                // A fork never gets here: `can_fork` is asked first, and going on
                // with the parent's id instead would put two panes on one
                // conversation.
                if let Start::Resume(prev) = start {
                    cmd.extend(["--conversation".into(), prev.to_string()]);
                }
                // One word with `=`, so a prompt that starts with a dash is a prompt
                // and not an option.
                if let Some(p) = prompt {
                    cmd.push(format!("--prompt-interactive={p}"));
                }
            }
        }
        cmd
    }
}

impl std::fmt::Display for Agent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Agent::Claude => "Claude Code",
            Agent::Codex => "Codex",
            Agent::Agy => "Antigravity",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each agent's spelling of the same request, and nothing for a default.
    #[test]
    fn the_model_and_effort_are_each_agents_own_flags() {
        let both = Launch {
            model: Some("haiku".into()),
            effort: Some("low".into()),
        };
        assert_eq!(
            Agent::Claude.launch_flags(&both),
            ["--model", "haiku", "--effort", "low"]
        );
        assert_eq!(
            Agent::Codex.launch_flags(&both),
            ["-m", "haiku", "-c", "model_reasoning_effort=\"low\""]
        );
        assert!(Agent::Claude.launch_flags(&Launch::default()).is_empty());
        // Codex's flags go before its positionals, so a resume still reads its id.
        assert_eq!(
            Agent::Codex.argv(
                uuid::Uuid::nil(),
                Start::Resume("p"),
                Agent::Codex.launch_flags(&both),
                None
            ),
            [
                "codex",
                "resume",
                "-m",
                "haiku",
                "-c",
                "model_reasoning_effort=\"low\"",
                "--",
                "p"
            ]
        );
    }

    /// Refused before the spawn: an effort the agent does not take, and a model
    /// that could read as a flag.
    #[test]
    fn a_launch_the_agent_would_refuse_is_refused_first() {
        let with = |model: Option<&str>, effort: Option<&str>| Launch {
            model: model.map(String::from),
            effort: effort.map(String::from),
        };
        assert!(with(Some("claude-sonnet-5-5"), Some("max"))
            .check(Agent::Claude)
            .is_ok());
        assert!(with(None, Some("minimal")).check(Agent::Codex).is_ok());
        assert!(with(None, Some("minimal")).check(Agent::Claude).is_err());
        assert!(with(None, Some("max")).check(Agent::Codex).is_err());
        assert!(with(Some("--dangerously-skip-permissions"), None)
            .check(Agent::Claude)
            .is_err());
        assert!(with(Some("opus; rm -rf"), None)
            .check(Agent::Claude)
            .is_err());
    }

    fn flags() -> Vec<String> {
        vec!["-x".to_string()]
    }

    #[test]
    fn claude_is_told_the_daemons_id_on_every_start_but_a_resume() {
        let id = uuid::Uuid::nil();
        let s = id.to_string();
        assert_eq!(
            Agent::Claude.argv(id, Start::New, flags(), Some("ignored")),
            ["claude", "--session-id", &s, "-x"]
        );
        assert_eq!(
            Agent::Claude.argv(id, Start::Resume("p"), flags(), None),
            ["claude", "--resume", "p", "-x"]
        );
        assert_eq!(
            Agent::Claude.argv(id, Start::Fork("p"), flags(), None),
            [
                "claude",
                "--session-id",
                &s,
                "--resume",
                "p",
                "--fork-session",
                "-x"
            ]
        );
    }

    #[test]
    fn codex_takes_its_subcommand_first_and_its_positionals_last() {
        let id = uuid::Uuid::nil();
        assert_eq!(
            Agent::Codex.argv(id, Start::New, flags(), None),
            ["codex", "-x"]
        );
        assert_eq!(
            Agent::Codex.argv(id, Start::New, flags(), Some("-p looks like a flag")),
            ["codex", "-x", "--", "-p looks like a flag"]
        );
        assert_eq!(
            Agent::Codex.argv(id, Start::Resume("01a1"), flags(), Some("go")),
            ["codex", "resume", "-x", "--", "01a1", "go"]
        );
        assert_eq!(
            Agent::Codex.argv(id, Start::Fork("01a1"), flags(), None),
            ["codex", "fork", "-x", "--", "01a1"]
        );
    }

    #[test]
    fn agy_resumes_by_flag_and_its_prompt_is_one_word() {
        let id = uuid::Uuid::nil();
        assert_eq!(
            Agent::Agy.argv(id, Start::New, flags(), Some("-p looks like a flag")),
            ["agy", "-x", "--prompt-interactive=-p looks like a flag"]
        );
        assert_eq!(
            Agent::Agy.argv(id, Start::Resume("01a1"), flags(), None),
            ["agy", "-x", "--conversation", "01a1"]
        );
    }

    #[test]
    fn a_record_without_an_agent_is_claude() {
        #[derive(Deserialize)]
        struct R {
            #[serde(default)]
            agent: Agent,
        }
        let r: R = serde_json::from_str("{}").unwrap();
        assert_eq!(r.agent, Agent::Claude);
        assert_eq!(serde_json::to_string(&Agent::Codex).unwrap(), "\"codex\"");
    }
}
