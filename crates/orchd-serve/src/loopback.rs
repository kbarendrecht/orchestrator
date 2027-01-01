//! One HTTP request to another of this app's own processes, by hand.
//!
//! A second launch calls the host before it has a runtime, and the host calls a checkout's
//! daemon for a phone. Both are one small request over loopback, where `curl` would cost a
//! process for each and put the token in a list every user of the machine can read.

use anyhow::{bail, Context, Result};
use std::io::{Read as _, Write as _};
use std::time::Duration;

/// How long a server on this machine may take to accept.
const CONNECT: Duration = Duration::from_secs(2);

/// Whom to call, and on which token.
#[derive(Debug, Clone, Copy)]
pub struct To<'a> {
    pub port: u16,
    pub token: &'a str,
}

/// POST `body`, or GET without one. A refusal is an error that says the server's own
/// sentence. Blocking: call it off the runtime.
///
/// No `Origin`, which is what says that the caller is not a page (`orchd::api::origin_ok`).
pub fn call(
    to: To,
    route: &str,
    body: Option<&serde_json::Value>,
    within: Duration,
) -> Result<serde_json::Value> {
    let To { port, token } = to;
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = std::net::TcpStream::connect_timeout(&addr, CONNECT)
        .with_context(|| format!("nothing is listening on port {port}"))?;
    stream.set_read_timeout(Some(within))?;
    stream.set_write_timeout(Some(within))?;
    let verb = if body.is_some() { "POST" } else { "GET" };
    let body = body.map(ToString::to_string).unwrap_or_default();
    write!(
        stream,
        "{verb} {route} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nx-orch-token: {token}\r\n\
         content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )?;
    let mut answer = String::new();
    stream
        .read_to_string(&mut answer)
        .context("the answer did not come in time")?;
    let (head, said) = answer
        .split_once("\r\n\r\n")
        .context("the answer was not HTTP")?;
    let json = serde_json::from_str::<serde_json::Value>(said);
    if head.split_whitespace().nth(1) != Some("200") {
        // A refusal's body is `{"error": …}`, and the sentence is what is for a person.
        let why = json
            .ok()
            .and_then(|v| Some(v.get("error")?.as_str()?.to_string()));
        bail!("{}", why.as_deref().unwrap_or(said.trim()));
    }
    json.context("the answer was not JSON")
}
