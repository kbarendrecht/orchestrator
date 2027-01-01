//! The handful of Socket.IO packets this host and a relay say to each other, as text.
//!
//! Engine.IO 4 puts one digit before a packet and Socket.IO 5 a second one. Only the default
//! namespace and only text: nothing on this connection carries an attachment. Read from
//! `packages/happy-server-rs/src/{engine,sio}.rs` in `slopus/happy` (MIT).

use serde_json::{json, Value};
use std::time::Duration;

#[derive(Debug, PartialEq)]
pub enum Packet {
    /// The transport is up, and a relay that is silent for this long is gone.
    Open(Duration),
    Ping,
    Close,
    /// The relay took the token.
    Connected,
    Refused(String),
    Event {
        /// What its answer has to carry, when it wants one.
        id: Option<u64>,
        name: String,
        arg: Value,
    },
    Answer {
        id: u64,
        arg: Value,
    },
    /// Something this client has no use for.
    Other,
}

pub const PONG: &str = "3";

pub fn connect(auth: &Value) -> String {
    format!("40{auth}")
}

pub fn event(id: Option<u64>, name: &str, arg: &Value) -> String {
    let id = id.map(|n| n.to_string()).unwrap_or_default();
    format!("42{id}{}", json!([name, arg]))
}

pub fn answer(id: u64, arg: &Value) -> String {
    format!("43{id}{}", json!([arg]))
}

pub fn read(text: &str) -> Packet {
    let (engine, rest) = split_digit(text);
    match engine {
        Some(0) => Packet::Open(silence(rest)),
        Some(1) => Packet::Close,
        Some(2) => Packet::Ping,
        Some(4) => message(rest),
        _ => Packet::Other,
    }
}

fn message(text: &str) -> Packet {
    let (kind, rest) = split_digit(text);
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let (id, data) = rest.split_at(digits);
    let id = id.parse().ok();
    let mut args = serde_json::from_str(data).unwrap_or(Value::Null);
    let mut take = |i: usize| args.get_mut(i).map(Value::take).unwrap_or_default();
    match (kind, id) {
        (Some(0), _) => Packet::Connected,
        (Some(1), _) => Packet::Close,
        (Some(2), id) => match take(0) {
            Value::String(name) => Packet::Event {
                id,
                name,
                arg: take(1),
            },
            _ => Packet::Other,
        },
        (Some(3), Some(id)) => Packet::Answer { id, arg: take(0) },
        (Some(4), _) => {
            let why = args.get("message").and_then(Value::as_str);
            Packet::Refused(why.unwrap_or("it gave no reason").to_string())
        }
        _ => Packet::Other,
    }
}

fn split_digit(text: &str) -> (Option<u32>, &str) {
    let mut chars = text.chars();
    let digit = chars.next().and_then(|c| c.to_digit(10));
    (digit, chars.as_str())
}

/// The relay says how often it pings and how long it waits for an answer itself.
fn silence(open: &str) -> Duration {
    let open: Value = serde_json::from_str(open).unwrap_or_default();
    let ms = |name: &str, default: u64| open.get(name).and_then(Value::as_u64).unwrap_or(default);
    Duration::from_millis(ms("pingInterval", 25_000).saturating_add(ms("pingTimeout", 20_000)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_packet_a_relay_sends_is_read() {
        let open = r#"0{"sid":"a","upgrades":[],"pingInterval":15000,"pingTimeout":45000}"#;
        assert_eq!(read(open), Packet::Open(Duration::from_secs(60)));
        assert_eq!(read("2"), Packet::Ping);
        assert_eq!(read("1"), Packet::Close);
        assert_eq!(read("41"), Packet::Close);
        assert_eq!(read(r#"40{"sid":"b"}"#), Packet::Connected);
        assert_eq!(
            read(r#"44{"message":"Invalid authentication token"}"#),
            Packet::Refused("Invalid authentication token".into())
        );
        let event = |id| Packet::Event {
            id,
            name: "rpc-request".into(),
            arg: json!({ "params": "1[" }),
        };
        assert_eq!(
            read(r#"4212["rpc-request",{"params":"1["}]"#),
            event(Some(12))
        );
        assert_eq!(read(r#"42["rpc-request",{"params":"1["}]"#), event(None));
        assert_eq!(
            read(r#"430[{"result":"success"}]"#),
            Packet::Answer {
                id: 0,
                arg: json!({ "result": "success" })
            }
        );
    }

    #[test]
    fn a_packet_that_makes_no_sense_is_not_a_panic() {
        for text in [
            "", "é", "4", "42", "42[", "42[]", "42[1]", "43[1]", "9", "451-[]",
        ] {
            assert_eq!(read(text), Packet::Other, "{text}");
        }
        assert_eq!(
            read("4399999999999999999999999[1]"),
            Packet::Other,
            "a number too long for an id"
        );
    }

    #[test]
    fn what_is_sent_reads_back() {
        let arg = json!({ "a": [1, "é\n"] });
        let sent = Packet::Event {
            id: Some(7),
            name: "x".into(),
            arg: arg.clone(),
        };
        assert_eq!(read(&event(Some(7), "x", &arg)), sent);
        assert_eq!(read(&answer(3, &arg)), Packet::Answer { id: 3, arg });
        assert_eq!(connect(&json!({ "token": "t" })), r#"40{"token":"t"}"#);
    }
}
