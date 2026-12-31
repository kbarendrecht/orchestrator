//! What a program tells its terminal, read off a pty's output: the `OSC` sequences,
//! and the status protocol an agent speaks in them.
//!
//! **An agent reports its state to the terminal, and orchd is the terminal.** The
//! protocol is `OSC 7501`, the Program Status Protocol. It says what no hook does: that
//! a prompt was answered, and that a turn was escaped. `docs/traps/claude-code.md` has
//! what each agent sends.

use base64::Engine;

/// Splits a stream into the bodies of its `OSC` sequences, wherever a read ends.
#[derive(Default)]
pub struct Oscs {
    /// A sequence that has begun and not ended, since a read may end inside one.
    partial: Vec<u8>,
}

impl Oscs {
    /// How long an unfinished sequence is kept before it is taken for something else.
    const LONGEST: usize = 16 * 1024;

    /// Give `each` the body of every sequence that ends in `bytes`.
    pub fn read(&mut self, bytes: &[u8], mut each: impl FnMut(&[u8])) {
        // Most output is text and colours, so nothing is copied until one begins.
        if self.partial.is_empty() && !bytes.contains(&0x1b) {
            return;
        }
        self.partial.extend_from_slice(bytes);
        let mut rest = self.partial.as_slice();
        loop {
            let Some(esc) = rest.iter().position(|b| *b == 0x1b) else {
                rest = &[];
                break;
            };
            rest = rest.get(esc..).unwrap_or_default();
            match rest.get(1) {
                None => break,
                Some(b']') => {}
                Some(_) => {
                    rest = rest.get(1..).unwrap_or_default();
                    continue;
                }
            }
            let body = rest.get(2..).unwrap_or_default();
            let Some(end) = body.iter().position(|b| matches!(b, 0x07 | 0x1b)) else {
                break;
            };
            each(body.get(..end).unwrap_or_default());
            // The terminator stays: an escape there may open the next sequence.
            rest = body.get(end..).unwrap_or_default();
        }
        self.partial = if rest.len() > Self::LONGEST {
            Vec::new()
        } else {
            rest.to_vec()
        };
    }
}

/// The answer to an agent asking whether its terminal reads the protocol.
///
/// **It has to go before the answer to `CSI c`**, which the page's xterm sends: an agent
/// asks both at once and takes a device answer that comes first for a no. So the pty's
/// reader thread writes it, before any client sees the question.
pub const STATUS_READ: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

/// What an agent last said about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Working,
    /// The turn is over.
    Done,
    /// At its prompt. `cut_short` when it went there straight from work or from a
    /// prompt, which is what an escape looks like: a finished turn says `Done`.
    Idle {
        cut_short: bool,
    },
    Error,
    Blocked {
        on: BlockedOn,
        /// In the agent's own words, `approve Bash: touch x`. Codex sends none.
        words: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockedOn {
    Permission,
    Question,
    /// It has to be signed in.
    Auth,
}

/// What one `OSC 7501` said.
#[derive(Debug, PartialEq, Eq)]
pub enum Said {
    /// The question [`STATUS_READ`] answers.
    Asks,
    Now(Status),
    /// It took its report back, as an agent does when it exits.
    Nothing,
}

impl Status {
    /// The longest text kept. It rides every snapshot, and a card shows a few lines.
    const WORDS: usize = 600;

    /// Read an `OSC` body, `None` for any other sequence and for a report about one of
    /// the agent's own subagents, which carries an `id`.
    ///
    /// A state or a kind this build does not know is `None` too, so a newer agent leaves
    /// the state where the hooks have it.
    pub fn read(osc: &[u8], before: Option<&Status>) -> Option<Said> {
        let body = std::str::from_utf8(osc.strip_prefix(b"7501;")?).ok()?;
        if body == "?" {
            return Some(Said::Asks);
        }
        let field = |name: &str| {
            body.split(':')
                .find_map(|f| f.strip_prefix(name)?.strip_prefix('='))
        };
        if field("id").is_some() {
            return None;
        }
        Some(Said::Now(match field("state")? {
            "working" => Status::Working,
            "done" => Status::Done,
            "error" => Status::Error,
            "idle" => Status::Idle {
                cut_short: match before {
                    Some(Status::Working | Status::Blocked { .. }) => true,
                    // Said twice, and a reader may only have seen the second.
                    Some(Status::Idle { cut_short }) => *cut_short,
                    _ => false,
                },
            },
            "blocked" => Status::Blocked {
                on: match field("kind") {
                    Some("permission") => BlockedOn::Permission,
                    Some("question") => BlockedOn::Question,
                    Some("auth") => BlockedOn::Auth,
                    _ => return None,
                },
                words: field("msg").and_then(words),
            },
            "clear" => return Some(Said::Nothing),
            _ => return None,
        }))
    }
}

/// A `msg` field: base64 over UTF-8, with or without its padding.
fn words(b64: &str) -> Option<String> {
    let raw = base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(b64.trim_end_matches('='))
        .ok()?;
    let text: String = String::from_utf8(raw)
        .ok()?
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(Status::WORDS)
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(reads: &[&[u8]]) -> Vec<String> {
        let (mut oscs, mut got) = (Oscs::default(), Vec::new());
        for r in reads {
            oscs.read(r, |o| got.push(String::from_utf8_lossy(o).into_owned()));
        }
        got
    }

    #[test]
    fn a_sequence_is_read_wherever_a_read_ends() {
        let out = b"text\x1b[2J\x1b]2;a title\x07more\x1b]7501;state=idle\x1b\\\x1b]0;b\x07";
        for cut in 0..=out.len() {
            let (a, b) = out.split_at(cut);
            assert_eq!(
                all(&[a, b]),
                ["2;a title", "7501;state=idle", "0;b"],
                "{cut}"
            );
        }
        let endless = [b"\x1b]52;".as_slice(), &vec![b'x'; 20_000]].concat();
        assert_eq!(all(&[&endless, b"\x1b]2;after\x07"]), ["2;after"]);
    }

    fn now(body: &str) -> Option<Said> {
        Status::read(body.as_bytes(), None)
    }

    /// The reports as each agent sent them on 2026-12-31.
    #[test]
    fn a_report_is_read_as_the_agents_send_it() {
        assert_eq!(now("7501;?"), Some(Said::Asks));
        assert_eq!(
            now("7501;state=working:app=codex"),
            Some(Said::Now(Status::Working))
        );
        let blocked = |on, words: Option<&str>| {
            Some(Said::Now(Status::Blocked {
                on,
                words: words.map(str::to_string),
            }))
        };
        assert_eq!(
            now("7501;state=blocked:app=claude-code:kind=permission:msg=YXBwcm92ZSBCYXNoOiB0b3VjaCB4"),
            blocked(BlockedOn::Permission, Some("approve Bash: touch x"))
        );
        assert_eq!(
            now("7501;state=blocked:app=codex:kind=permission"),
            blocked(BlockedOn::Permission, None)
        );
        assert_eq!(
            now("7501;state=blocked:kind=auth:app=antigravity:msg=U2lnbiBpbiByZXF1aXJlZA=="),
            blocked(BlockedOn::Auth, Some("Sign in required"))
        );
        // A subagent's, our own answer echoed back, and what nobody defined yet.
        for other in [
            "7501;state=working:id=a7:title=eA==",
            "7501;state=clear:id=a7",
            "7501;?:states=idle",
            "7501;state=blocked:kind=payment",
            "7501;state=dreaming",
            "2;state=idle",
        ] {
            assert_eq!(now(other), None, "{other}");
        }
        assert_eq!(now("7501;state=clear"), Some(Said::Nothing));
    }

    #[test]
    fn only_idle_right_after_work_was_cut_short() {
        let idle = |before: Option<Status>| {
            Status::read(b"7501;state=idle", before.as_ref())
                == Some(Said::Now(Status::Idle { cut_short: true }))
        };
        assert!(idle(Some(Status::Working)));
        assert!(!idle(None), "it only just started");
        assert!(!idle(Some(Status::Done)), "the turn had ended");
    }
}
