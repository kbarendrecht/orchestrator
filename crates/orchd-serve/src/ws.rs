use axum::{
    extract::{
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::sync::Arc;
use uuid::Uuid;

use orchd::model::{State as SessionState, TurnReason};
use orchd::pty::PtyHandle;
use orchd::state::AppState;

#[derive(Deserialize)]
pub struct WsQuery {
    pub token: String,
    #[serde(default)]
    pub target: Option<String>,
}

/// The close code that says the pty's process ended, rather than the connection.
///
/// **4000-4999 is the application range**, and the distinction is the whole point:
/// every standard code describes the socket, while the page's question is whether
/// there is still a process to reattach to. `term.js` stops its backoff on this one
/// and keeps retrying on everything else (#32).
pub const PTY_EXITED: u16 = 4000;

/// Browsers cannot set headers on a WebSocket handshake, so the token rides in
/// the query string. It never leaves the loopback interface (§12).
///
/// A refusal is warned about by the caller, for the reason `orchd::api::guard`
/// gives: the socket closes with three words and no way to tell the rules apart.
fn authorised(app: &AppState, q: &WsQuery) -> bool {
    q.token == app.token
}

// ---------------------------------------------------------------------------
// State stream
// ---------------------------------------------------------------------------

pub async fn events(
    State(app): State<Arc<AppState>>,
    Query(q): Query<WsQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    if !authorised(&app, &q) {
        tracing::warn!("refused: the events socket was dialled without the app token");
        return (StatusCode::UNAUTHORIZED, "bad token").into_response();
    }
    ws.on_upgrade(move |socket| events_loop(app, socket))
}

async fn events_loop(app: Arc<AppState>, mut socket: WebSocket) {
    let mut sub = app.events.subscribe();

    // The SPA is stateless and disposable: it gets a full snapshot on connect
    // rather than replaying a delta log (§1).
    if let Ok(json) = serde_json::to_string(&app.snapshot().await) {
        if socket.send(Message::Text(json)).await.is_err() {
            return;
        }
    }

    // One socket, no `split()`: `select!` drops its pending futures before it runs
    // the chosen arm, so the `recv` borrow is gone by the time an arm sends. That
    // is what let the `futures` crate go.
    loop {
        tokio::select! {
            msg = sub.recv() => match msg {
                Ok(json) => {
                    if socket.send(Message::Text(json)).await.is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    // Snapshots are whole, so a dropped one costs nothing but
                    // freshness; send the current state and carry on.
                    if let Ok(json) = serde_json::to_string(&app.snapshot().await) {
                        if socket.send(Message::Text(json)).await.is_err() {
                            break;
                        }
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

// ---------------------------------------------------------------------------
// Pty attach
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientMessage {
    Resize { rows: u16, cols: u16 },
}

pub async fn pty(
    State(app): State<Arc<AppState>>,
    Query(q): Query<WsQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    if !authorised(&app, &q) {
        tracing::warn!("refused: the pty socket was dialled without the app token");
        return (StatusCode::UNAUTHORIZED, "bad token").into_response();
    }
    let Some(target) = q.target.clone() else {
        return (StatusCode::BAD_REQUEST, "missing target").into_response();
    };
    let Some(handle) = resolve(&app, &target).await else {
        return (StatusCode::NOT_FOUND, "no such pty").into_response();
    };
    // A session's pane, as opposed to the drawer's shells: only a session has a turn
    // to interrupt. Parsed from the target rather than looked up again, since
    // `resolve` has just proved this one exists.
    let session = target
        .strip_prefix("session:")
        .and_then(|rest| Uuid::parse_str(rest).ok());
    ws.on_upgrade(move |socket| pty_loop(app, session, target, handle, socket))
}

/// Targets are named and enumerated — there is no endpoint that runs an
/// arbitrary command (§12).
async fn resolve(app: &Arc<AppState>, target: &str) -> Option<Arc<PtyHandle>> {
    let inner = app.inner.read().await;
    if let Some(rest) = target.strip_prefix("session:") {
        let id = Uuid::parse_str(rest).ok()?;
        return inner.sessions.get(&id).and_then(|s| s.pty.clone());
    }
    if let Some(rest) = target.strip_prefix("proc:") {
        return inner
            .workspaces
            .values()
            .flat_map(|w| w.processes.iter())
            .find(|p| p.id == rest)
            .and_then(|p| p.pty.clone());
    }
    None
}

/// Whether these bytes are you telling the agent to stop.
///
/// `ESC` and `^C` both do it in Claude Code's TUI, and the pane is the only way
/// either reaches the pty.
///
/// **A *bare* escape, not an escape anywhere in the chunk.** `0x1b` is the first
/// byte of every escape sequence a terminal sends — arrow keys are `ESC [ A`,
/// bracketed paste opens `ESC [ 200 ~`, and a TUI with mouse reporting on emits one
/// per movement. Matching on "contains" would have read all of that as an
/// interrupt, so pressing Up mid-turn, or just moving the mouse across the pane,
/// would have declared the turn over. Alt+key is `ESC` plus the key, and is
/// correctly not one either.
///
/// `^C` needs no such care: `0x03` is not a byte any sequence carries.
fn is_interrupt(data: &[u8]) -> bool {
    data == [0x1b] || data.contains(&0x03)
}

/// Say that somebody typed into this session, for the automation rule that may have
/// started it. Whether there was anything to say.
///
/// The page also sends what no person typed: xterm answers the terminal's own
/// questions and reports focus and the wheel, all of them escape sequences. A paste
/// is the one escape sequence that is a person.
async fn tell_typed(app: &Arc<AppState>, session: Option<Uuid>, data: &[u8]) -> bool {
    let Some(id) = session else { return true };
    let typed = data.first().is_some_and(|b| *b != 0x1b) || data.starts_with(b"\x1b[200~");
    if typed {
        orchd::trigger_run::typed_into(app, id).await;
    }
    typed
}

/// The keystrokes a pty may have: all of them, except `^Z` for an agent.
///
/// **Claude Code suspends itself on `^Z`, and nothing here can bring it back.** It
/// hands the terminal back and stops, for a shell to `fg` it later. There is no
/// shell: the daemon owns the pty, so the process group is orphaned and the kernel
/// drops the stop. What is left is a live process that believes it is suspended,
/// with a pane that echoes your typing and never draws again. Recorded against
/// Claude Code in a pty of its own: `SIGCONT` redraws it, and nothing a person
/// types does. So the byte is not sent. A shell or a process pane keeps it, since
/// a shell has job control of its own to answer it with.
///
/// `0x1a` is not a byte any escape sequence or UTF-8 carries, so dropping it cannot
/// cut another key in half. The vendored xterm has no extended key mode that
/// would spell `^Z` any other way.
fn to_pty(data: &[u8], agent: bool) -> std::borrow::Cow<'_, [u8]> {
    if agent && data.contains(&0x1a) {
        data.iter().copied().filter(|b| *b != 0x1a).collect()
    } else {
        std::borrow::Cow::Borrowed(data)
    }
}

/// Move a session off `Working` because you just cut its turn short.
///
/// **The only signal there is.** Claude Code's `Stop` hook does not fire on a user
/// interrupt, and the `idle_prompt` notification did not arrive either — so without
/// this the session sits in `Working` until it happens to finish a *later* turn, and
/// a conversation you abandoned mid-thought sits there for good. The pane is where
/// the escape is typed, so the pane is where the daemon can know.
///
/// **And out of a question or a permission prompt.** An escape there rejects the
/// tool and interrupts the turn, and then no hook fires: `PostToolUse` skips a
/// rejected tool and `Stop` skips an interrupt. The session sat on "needs
/// permission" until your next prompt. An escape at the plain prompt dismisses
/// something and is not a turn ending, so `Ready` and a finished turn stay.
pub(crate) async fn note_interrupt(app: &Arc<AppState>, id: Uuid) {
    {
        let mut inner = app.inner.write().await;
        match inner.sessions.get_mut(&id) {
            Some(s)
                if matches!(
                    s.state,
                    SessionState::Working
                        | SessionState::YourTurn {
                            reason: TurnReason::AskedAQuestion | TurnReason::NeedsPermission,
                            ..
                        }
                ) =>
            {
                // The wait was on the tool the escape just rejected.
                s.waits_on_tool = None;
                s.set_state(SessionState::YourTurn {
                    since: std::time::SystemTime::now(),
                    reason: TurnReason::Interrupted,
                })
            }
            _ => return,
        }
    }
    app.notify().await;
    // An escaped turn sends no `Stop`, so this is the only moment it is known to
    // be over, and a message that waited for it goes in now.
    app.deliver_inbox(id).await;
    app.tell_unread_soon(id);
}

async fn pty_loop(
    app: Arc<AppState>,
    session: Option<Uuid>,
    target: String,
    handle: Arc<PtyHandle>,
    socket: WebSocket,
) {
    // The one place a pane going deaf becomes a line somebody can read. The SPA
    // reconnects a dropped pty socket on its own, but "typing does nothing" used to
    // leave no trace at either end (#7); this names the client attaching and, below,
    // why it left.
    tracing::info!(%target, "pty client attached");
    let mut socket = socket;

    // Subscribe before replaying, so output produced during the replay is
    // queued rather than lost.
    let mut sub = handle.subscribe();
    let snapshot = handle.replay();
    if !snapshot.is_empty() && socket.send(Message::Binary(snapshot)).await.is_err() {
        return;
    }

    let writer = handle.clone();
    let exit = handle.clone();
    // Why the loop ended, for the detach line below. Defaults to the client going,
    // which is every reconnect, a tab close and a window shutdown; the process
    // ending overrides it.
    let mut reason = "client left";
    /* **And the page is told, not only the log** (#32). A closed socket is
    ambiguous from the browser: the pane reconnects with backoff because a dropped
    one used to eat every keystroke under a blinking cursor (#7), so without a
    reason it retried forever against a shell somebody had typed `exit` into. The
    daemon is the only side that knows the difference, and it already computes it
    on this line. */
    let mut exited = false;
    // Once per socket: the first keystroke says whose session it is, and a write
    // lock per key would not.
    let mut told = false;
    loop {
        tokio::select! {
            // The broadcast Sender lives in the PtyHandle, so `recv()` never
            // errors on its own — without this the socket would outlive the
            // process it is attached to, and a drawer full of dead shells would
            // keep as many open sockets as it had corpses.
            _ = exit.wait() => {
                // The reader thread may still be draining the pty when the
                // child is reaped, so give it a moment before taking what is
                // left; otherwise the last lines of output are lost.
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                while let Ok(bytes) = sub.try_recv() {
                    if socket.send(Message::Binary(bytes.to_vec())).await.is_err() {
                        break;
                    }
                }
                reason = "process exited";
                exited = true;
                break;
            }
            out = sub.recv() => match out {
                Ok(bytes) => {
                    if socket.send(Message::Binary(bytes.to_vec())).await.is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    // A client too slow to keep up resyncs from the ring buffer
                    // rather than receiving a torn stream.
                    //
                    // **Resubscribe first, or the resync duplicates output.** After
                    // `Lagged`, tokio leaves the receiver at the *oldest retained*
                    // chunk — so the next several `recv`s replay bytes the snapshot
                    // below already carries, and the pane shows them twice.
                    // Resubscribing drops that backlog and starts from now, which is
                    // the same subscribe-then-snapshot order the initial attach uses.
                    sub = sub.resubscribe();
                    if socket.send(Message::Binary(handle.replay())).await.is_err() {
                        break;
                    }
                }
                Err(_) => {
                    reason = "process exited";
                    exited = true;
                    break;
                }
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Binary(data))) => {
                    let _ = writer.write(&to_pty(&data, session.is_some()));
                    told = told || tell_typed(&app, session, &data).await;
                    if let Some(id) = session.filter(|_| is_interrupt(&data)) {
                        note_interrupt(&app, id).await;
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    match serde_json::from_str::<ClientMessage>(&text) {
                        Ok(ClientMessage::Resize { rows, cols }) => {
                            let _ = writer.resize(rows, cols);
                        }
                        // Anything else is keystrokes that arrived as text.
                        Err(_) => {
                            let _ = writer.write(&to_pty(text.as_bytes(), session.is_some()));
                            told = told || tell_typed(&app, session, text.as_bytes()).await;
                            if let Some(id) = session.filter(|_| is_interrupt(text.as_bytes())) {
                                note_interrupt(&app, id).await;
                            }
                        }
                    }
                }
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                _ => {}
            },
        }
    }
    /* A code in the application range, because every standard one already means
    something about the *connection*: this is about the process behind it, and the
    page has to tell the two apart to know whether reattaching could ever work.
    Best effort — a socket the client has already dropped takes no close frame, and
    that path is the one where nobody is waiting for the answer anyway. */
    if exited {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: PTY_EXITED,
                reason: "process exited".into(),
            })))
            .await;
    }
    tracing::info!(%target, reason, "pty client detached");
}

#[cfg(test)]
mod tests {
    use super::{is_interrupt, to_pty};

    /// `^Z` never reaches an agent, and nothing else is touched on the way.
    #[test]
    fn an_agent_never_gets_a_suspend() {
        assert_eq!(to_pty(b"\x1a", true).as_ref(), b"");
        assert_eq!(to_pty(b"ab\x1acd", true).as_ref(), b"abcd");
        // A shell has job control, so its `^Z` goes through.
        assert_eq!(to_pty(b"\x1a", false).as_ref(), b"\x1a");
        // Every other key goes through as it came, arrows and a paste included.
        for keys in [
            &b"hello"[..],
            b"\x1b[A",
            b"\x03",
            b"\x1b[200~x\x1b[201~",
            "é".as_bytes(),
        ] {
            assert_eq!(to_pty(keys, true).as_ref(), keys);
        }
    }

    /// The distinction the whole detector turns on: `0x1b` leads every escape
    /// sequence a terminal sends, so anything looser than "the chunk *is* an
    /// escape" reads ordinary typing as the end of a turn.
    #[test]
    fn only_a_bare_escape_or_a_ctrl_c_counts() {
        assert!(is_interrupt(b"\x1b"), "the escape key");
        assert!(is_interrupt(b"\x03"), "^C");

        // Every one of these arrives while you are watching a turn, and none of
        // them means stop.
        for ordinary in [
            &b"\x1b[A"[..],          // up arrow
            b"\x1b[B",               // down
            b"\x1b[200~hi\x1b[201~", // bracketed paste
            b"\x1b[M   ",            // a mouse report, one per movement
            b"\x1bb",                // alt+b
            b"hello",
            b"",
        ] {
            assert!(!is_interrupt(ordinary), "{ordinary:?} is not an interrupt");
        }
    }
}
