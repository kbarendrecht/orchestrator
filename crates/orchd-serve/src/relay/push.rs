//! A notification on the paired phone, when a session stops and you are not here.
//!
//! The relay can only push to Happy's own app, so this host sends Web Push itself, to the
//! address the phone's browser gave. What it says is sealed for that browser (RFC 8291):
//! the browser's maker carries it and cannot read it.
//!
//! **It says a session's name and its state, never the question**: it lies on a lock
//! screen. Three things hold one back, all looked at [`SETTLE`] after the session stopped:
//! you are at the desktop, the phone has read the conversation since, or it goes on again.

use super::keys;
use crate::session_list::{List, Project, Row, Sessions};
use anyhow::{anyhow, ensure, Context as _, Result};
use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_128_GCM};
use aws_lc_rs::agreement::{agree, PrivateKey, UnparsedPublicKey, ECDH_P256};
use aws_lc_rs::hkdf::{KeyType, Salt, HKDF_SHA256};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair as _, ECDSA_P256_SHA256_FIXED_SIGNING};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};
use uuid::Uuid;

/// From a session that stopped to a notification. An open phone reads the conversation
/// within it (every 2 s while the agent works), and a line that waited starts the next turn.
const SETTLE: Duration = Duration::from_secs(5);
/// Without a key or the mouse for this long you are not at the desktop.
const IDLE: Duration = Duration::from_secs(2 * 60);
/// How long the browser's maker keeps one for a phone that is off.
const TTL: Duration = Duration::from_secs(12 * 60 * 60);
/// Who sends it, which Apple refuses to go without. The project and not a person.
const CONTACT: &str = env!("CARGO_PKG_REPOSITORY");
const NAME_MAX: usize = 200;

/// `push.json` in the root config dir, for as long as the pairing. Private: with the key
/// and the address anybody can notify this phone.
#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    /// What this host signs with, as PKCS #8. The phone's address takes no other.
    key: String,
    phone: Option<Phone>,
}

/// Where a browser takes notifications, in its own words.
#[derive(Clone, Serialize, Deserialize)]
struct Phone {
    endpoint: String,
    p256dh: String,
    auth: String,
}

/// Why a session waits on you. `key` is another one for another wait.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wait {
    key: String,
    words: &'static str,
    /// The turn ended and nothing is asked.
    done: bool,
}

/// What was last seen of a session.
#[derive(Debug, Clone, Default)]
struct Seen {
    working: bool,
    /// The last wait, which stays when the session goes on: a daemon that restarts says
    /// "starting" and then the same question again.
    told: Option<String>,
}

struct Due {
    at: Instant,
    since: Instant,
    session: Uuid,
    key: String,
}

pub struct Push {
    file: Option<PathBuf>,
    /// The last key or mouse in the desktop's window.
    desk: Mutex<Option<Instant>>,
    /// When the phone last read each conversation.
    read: Mutex<HashMap<Uuid, Instant>>,
    /// One change of the file at a time.
    writing: tokio::sync::Mutex<()>,
}

#[derive(Deserialize)]
struct On {
    #[serde(flatten)]
    phone: Phone,
    /// Say so on the phone, which is how a person sees that it works.
    #[serde(default)]
    hello: bool,
}

impl Push {
    pub fn new(file: Option<PathBuf>) -> Self {
        Self {
            file,
            desk: Mutex::default(),
            read: Mutex::default(),
            writing: tokio::sync::Mutex::default(),
        }
    }

    /// Somebody is at the desktop, or its window lost the focus.
    pub fn desk(&self, here: bool) {
        *locked(&self.desk) = here.then(Instant::now);
    }

    fn at_desk(&self) -> bool {
        locked(&self.desk).is_some_and(|at| at.elapsed() < IDLE)
    }

    /// The phone asked for a conversation, which it does only while it shows it.
    pub fn read(&self, session: &Value) {
        let Ok(session) = Uuid::deserialize(session) else {
            return;
        };
        let mut read = locked(&self.read);
        read.retain(|_, at| at.elapsed() < SETTLE * 2);
        read.insert(session, Instant::now());
    }

    /// The phone's own requests about this, or `None` for any other.
    pub async fn call(&self, method: &str, params: &Value) -> Option<Result<Value, String>> {
        let done = match method {
            "orchd.push_key" => self.key().await,
            "orchd.push_on" => self.on(params).await,
            "orchd.push_off" => self.off().await,
            _ => return None,
        };
        Some(done.map_err(|e| format!("{e:#}")))
    }

    async fn key(&self) -> Result<Value> {
        let _one = self.writing.lock().await;
        let kept = match self.load().await? {
            Some(kept) => kept,
            None => {
                let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING)
                    .map_err(|_| anyhow!("no key could be made"))?;
                let key = pair.to_pkcs8v1().map_err(|_| anyhow!("the key is odd"))?;
                let kept = Kept {
                    key: keys::base64(key.as_ref()),
                    phone: None,
                };
                self.keep(kept.clone()).await?;
                kept
            }
        };
        Ok(json!({ "key": keys::base64url(kept.pair()?.public_key().as_ref()) }))
    }

    async fn on(&self, params: &Value) -> Result<Value> {
        let On { phone, hello } = On::deserialize(params).context("that is no address")?;
        phone.check()?;
        let _one = self.writing.lock().await;
        let mut kept = self.load().await?.context("ask for the key first")?;
        kept.phone = Some(phone.clone());
        if hello {
            let words = json!({ "title": "Notifications are on", "body": "This is how a session tells you that it waits." });
            let sent = send(kept.clone(), phone, words, None).await?;
            ensure!(
                sent,
                "the browser's push service does not know this phone; try again"
            );
        }
        self.keep(kept).await?;
        Ok(json!({ "on": true }))
    }

    async fn off(&self) -> Result<Value> {
        let _one = self.writing.lock().await;
        if let Some(mut kept) = self.load().await? {
            kept.phone = None;
            self.keep(kept).await?;
        }
        Ok(json!({ "on": false }))
    }

    /// The pairing ended.
    pub async fn forget(&self) -> Result<()> {
        let _one = self.writing.lock().await;
        let Some(file) = self.file.clone() else {
            return Ok(());
        };
        orchd::proc::run_blocking("removing the phone's address", || super::remove(file)).await?
    }

    async fn load(&self) -> Result<Option<Kept>> {
        let file = self.file.clone().context("there is no config dir")?;
        orchd::proc::run_blocking("reading the phone's address", || super::load(file)).await?
    }

    async fn keep(&self, kept: Kept) -> Result<()> {
        let file = self.file.clone().context("there is no config dir")?;
        orchd::proc::run_blocking("writing the phone's address", move || {
            orchd::atomic::write_private(&file, &serde_json::to_vec_pretty(&kept)?)
        })
        .await?
    }

    /// Follow the list and notify, until this is dropped.
    pub async fn watch(&self, sessions: &Sessions) {
        let mut list = sessions.subscribe();
        let mut seen = HashMap::new();
        let mut due: Vec<Due> = Vec::new();
        loop {
            let now = list.borrow_and_update().clone();
            for (session, key) in turned(&mut seen, &now) {
                due.retain(|d| d.session != session);
                let since = Instant::now();
                due.push(Due {
                    at: since + SETTLE,
                    since,
                    session,
                    key,
                });
            }
            let next = due.iter().map(|d| d.at).min();
            let wait = async {
                match next {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                moved = list.changed() => if moved.is_err() { return },
                () = wait => {
                    let now = sessions.list();
                    let ripe = Instant::now();
                    for d in due.extract_if(.., |d| d.at <= ripe) {
                        if self.at_desk() || self.was_read(&d) {
                            continue;
                        }
                        let Some((project, row)) = now.find(d.session) else { continue };
                        let Some(wait) = wait_of(row).filter(|w| w.key == d.key) else { continue };
                        let words = json!({
                            "session": d.session,
                            "title": name(project, row),
                            "body": format!("{} · {}", wait.words, project.name),
                        });
                        if let Err(e) = self.notify(words, d.session).await {
                            tracing::warn!("a phone was not notified: {e:#}");
                        }
                    }
                }
            }
        }
    }

    fn was_read(&self, due: &Due) -> bool {
        locked(&self.read)
            .get(&due.session)
            .is_some_and(|at| *at > due.since)
    }

    async fn notify(&self, words: Value, session: Uuid) -> Result<()> {
        let Some(kept) = self.load().await? else {
            return Ok(());
        };
        let Some(phone) = kept.phone.clone() else {
            return Ok(());
        };
        let to = phone.endpoint.clone();
        if send(kept, phone, words, Some(session)).await? {
            return Ok(());
        }
        // The app is off the phone, or the browser took the permission back. Unless it
        // gave another address meanwhile.
        let _one = self.writing.lock().await;
        if let Some(mut kept) = self.load().await? {
            if kept.phone.as_ref().is_some_and(|p| p.endpoint == to) {
                kept.phone = None;
                self.keep(kept).await?;
                tracing::info!("the phone takes no notifications any more");
            }
        }
        Ok(())
    }
}

/// Survives a panic under it, for the reason `host::locked` gives.
fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The sessions that began to wait on you since the last list.
///
/// A session seen for the first time is not one, and "done" comes only after work that was
/// seen: a start of the host, or a resume, would otherwise announce everything there is.
fn turned(seen: &mut HashMap<Uuid, Seen>, list: &List) -> Vec<(Uuid, String)> {
    let mut out = Vec::new();
    // A project that is down says its sessions again when it is back.
    for row in list
        .checkouts
        .iter()
        .filter(|p| p.live)
        .flat_map(|p| &p.said.sessions)
    {
        let wait = wait_of(row);
        let working = row.state["state"] == "working" && wait.is_none();
        let before = seen.get(&row.id).cloned();
        let mut now = Seen {
            working,
            told: before.as_ref().and_then(|b| b.told.clone()),
        };
        if let Some(wait) = wait {
            let news = before
                .is_some_and(|b| b.told.as_ref() != Some(&wait.key) && (b.working || !wait.done));
            if news {
                out.push((row.id, wait.key.clone()));
            }
            now.told = Some(wait.key);
        }
        seen.insert(row.id, now);
    }
    if list.checkouts.iter().all(|p| p.live) {
        seen.retain(|id, _| list.find(*id).is_some());
    }
    out
}

/// What `waitsOnYou` in `phone/js/words.js` counts, and a turn that ended.
fn wait_of(row: &Row) -> Option<Wait> {
    let asked = |key: &Value, words| {
        Some(Wait {
            key: key.to_string(),
            words,
            done: false,
        })
    };
    if let Some(ask) = &row.interaction {
        return asked(&ask["id"], "has a question");
    }
    let open = |of: &Option<Value>| of.as_ref().and_then(|v| v["open"].as_u64()).unwrap_or(0);
    let is = |of: &Option<Value>, what: &str| of.as_ref().is_some_and(|v| v[what] == true);
    if row.queue["waiting"] == true {
        // `orch wait` ends the turn. What it waits for is your answers, or a child's.
        let refine = open(&row.refine) > 0 && !is(&row.refine, "finished");
        let review = open(&row.review) > 0 || is(&row.review, "ready");
        let round = json!(["answers", row.state["since"]]);
        return (refine || review)
            .then(|| asked(&round, "waits for your answers"))
            .flatten();
    }
    let since = &row.state["since"];
    match row.state["state"].as_str()? {
        "error" => asked(&row.state, "stopped on an error"),
        "your_turn" => match row.state["reason"].as_str()? {
            "asked_a_question" => {
                let id = row.asking.as_ref().map_or(since, |a| &a["id"]);
                asked(id, "has a question")
            }
            "needs_permission" => asked(since, "needs a permission"),
            "needs_sign_in" => asked(since, "needs you to sign in"),
            "turn_complete" => Some(Wait {
                key: since.to_string(),
                words: "is done",
                done: true,
            }),
            // You did those yourself.
            _ => None,
        },
        _ => None,
    }
}

/// `rowName` in `web/js/row.js`.
fn name(project: &Project, row: &Row) -> String {
    let called = match row.pass.as_ref().map(|p| (&p["pr"], &p["command"])) {
        None => row.title.clone().unwrap_or_else(|| row.workspace.clone()),
        Some((number, command)) => {
            let pr = project.said.prs.iter().find(|p| *number == p.number);
            let title = row.name.clone().or_else(|| pr.map(|p| p.title.clone()));
            let kind = if command == "review" { "Review " } else { "" };
            format!("{kind}#{number} {}", title.unwrap_or_default())
        }
    };
    called.trim().chars().take(NAME_MAX).collect()
}

impl Kept {
    fn pair(&self) -> Result<EcdsaKeyPair> {
        keys::from_base64(&self.key)
            .and_then(|k| EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &k).ok())
            .context("the key for notifications cannot be read")
    }

    /// Who sends this, for the one service the phone is at (RFC 8292).
    fn proof(&self, endpoint: &str) -> Result<String> {
        let pair = self.pair()?;
        let uri = endpoint.parse::<axum::http::Uri>()?;
        let (scheme, host) = (uri.scheme_str(), uri.authority());
        let (scheme, host) = scheme.zip(host).context("that is no address")?;
        let until = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)? + TTL;
        let claims =
            json!({ "aud": format!("{scheme}://{host}"), "exp": until.as_secs(), "sub": CONTACT });
        let part = |v: Value| keys::base64url(v.to_string().as_bytes());
        let said = format!(
            "{}.{}",
            part(json!({ "typ": "JWT", "alg": "ES256" })),
            part(claims)
        );
        let signed = pair
            .sign(&SystemRandom::new(), said.as_bytes())
            .map_err(|_| anyhow!("the notification could not be signed"))?;
        let key = keys::base64url(pair.public_key().as_ref());
        Ok(format!(
            "vapid t={said}.{}, k={key}",
            keys::base64url(signed.as_ref())
        ))
    }
}

impl Phone {
    fn check(&self) -> Result<()> {
        let url = &self.endpoint;
        ensure!(
            url.parse::<axum::http::Uri>().is_ok()
                && (url.starts_with("https://") || super::is_loopback(url)),
            "that is not the address of a push service"
        );
        self.keys().map(|_| ())
    }

    fn keys(&self) -> Result<(Vec<u8>, Vec<u8>)> {
        let read = |k: &str| keys::from_base64url(k).context("the browser's key cannot be read");
        let (public, auth) = (read(&self.p256dh)?, read(&self.auth)?);
        ensure!(
            public.len() == 65 && public.first() == Some(&4) && auth.len() == 16,
            "the browser's key has a wrong length"
        );
        Ok((public, auth))
    }

    fn seal(&self, plain: &[u8]) -> Result<Vec<u8>> {
        let once = PrivateKey::generate(&ECDH_P256).map_err(|_| anyhow!("no key could be made"))?;
        self.seal_with(plain, &once, keys::random()?)
    }

    /// RFC 8291 in one record of RFC 8188.
    fn seal_with(&self, plain: &[u8], once: &PrivateKey, salt: [u8; 16]) -> Result<Vec<u8>> {
        let failed = |_| anyhow!("the notification could not be sealed");
        let (theirs, auth) = self.keys()?;
        let mine = once.compute_public_key().map_err(failed)?;
        let peer = UnparsedPublicKey::new(&ECDH_P256, &theirs);
        let info = [b"WebPush: info\0", &theirs[..], mine.as_ref()];
        let secret: [u8; 32] = agree(once, peer, aws_lc_rs::error::Unspecified, |shared| {
            derive(&auth, shared, &info)
        })
        .map_err(failed)?;
        let key: [u8; 16] =
            derive(&salt, &secret, &[b"Content-Encoding: aes128gcm\0"]).map_err(failed)?;
        let nonce: [u8; 12] =
            derive(&salt, &secret, &[b"Content-Encoding: nonce\0"]).map_err(failed)?;
        // The 2 says that this record is the last.
        let mut sealed = [plain, &[2]].concat();
        LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &key).map_err(failed)?)
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::empty(),
                &mut sealed,
            )
            .map_err(failed)?;
        let record = 4096_u32.to_be_bytes();
        Ok([&salt[..], &record, &[65], mine.as_ref(), &sealed].concat())
    }
}

fn derive<const N: usize>(
    salt: &[u8],
    secret: &[u8],
    info: &[&[u8]],
) -> Result<[u8; N], aws_lc_rs::error::Unspecified> {
    struct Len(usize);
    impl KeyType for Len {
        fn len(&self) -> usize {
            self.0
        }
    }
    let mut out = [0; N];
    Salt::new(HKDF_SHA256, salt)
        .extract(secret)
        .expand(info, Len(N))?
        .fill(&mut out)?;
    Ok(out)
}

/// `false` when the service says that this phone is gone.
async fn send(kept: Kept, phone: Phone, words: Value, session: Option<Uuid>) -> Result<bool> {
    orchd::proc::run_blocking("notifying a phone", move || {
        let body = phone.seal(words.to_string().as_bytes())?;
        let proof = kept.proof(&phone.endpoint)?;
        post(&phone.endpoint, &proof, session, &body)
    })
    .await?
}

/// With `curl`, as `relay::http`. The address and the signature are on stdin, because every
/// user of the machine can read an argv. The body is not text, so it is in a file: it is
/// sealed already.
fn post(endpoint: &str, proof: &str, session: Option<Uuid>, body: &[u8]) -> Result<bool> {
    let file = std::env::temp_dir().join(format!("orchd-push-{}", Uuid::new_v4()));
    std::fs::write(&file, body)?;
    let mut config = format!(
        "url = \"{}\"\n",
        endpoint.replace('\\', "\\\\").replace('"', "\\\"")
    );
    let mut header = |h: String| config.push_str(&format!("header = \"{h}\"\n"));
    header(format!("Authorization: {proof}"));
    header("Content-Encoding: aes128gcm".into());
    header("Content-Type: application/octet-stream".into());
    header(format!("TTL: {}", TTL.as_secs()));
    header("Urgency: high".into());
    if let Some(session) = session {
        // A newer one takes the place of one the phone has not had yet.
        header(format!("Topic: {}", session.simple()));
    }
    let body = format!("@{}", file.display());
    let argv = [
        "curl",
        "-sS",
        "--max-time",
        "10",
        "--retry",
        "2",
        "-o",
        "/dev/null",
        "-w",
        "%{http_code}",
        "--data-binary",
        &body,
        "--config",
        "-",
    ]
    .map(String::from);
    let out = orchd::proc::run_bounded_with_input(
        std::path::Path::new("/"),
        45,
        &argv,
        "the push service",
        Some(config.into_bytes()),
        &[],
        None,
    );
    let _ = std::fs::remove_file(&file);
    let out = out?;
    ensure!(
        out.status.success(),
        "the push service cannot be reached: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    match String::from_utf8_lossy(&out.stdout).trim() {
        "200" | "201" | "202" => Ok(true),
        "404" | "410" => Ok(false),
        status => Err(anyhow!("the push service answered {status}")),
    }
}

#[cfg(test)]
mod tests;
