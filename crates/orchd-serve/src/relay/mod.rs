//! This host on a relay, where a phone can find it.
//!
//! A phone cannot reach a desktop behind a router, so both dial a server that passes sealed
//! messages between them: `happy-server-self-host`, which people can run themselves. The
//! host is **one machine** there, whatever number of projects is open.
//!
//! **The relay is not trusted.** An agent runs what a phone tells it, so a relay that could
//! speak for a phone would have a shell here:
//! - The pairing code carries a secret the relay never sees, and the phone's answer has to
//!   hold it. Happy's own pairing has no such thing: a relay could approve itself.
//! - One method is registered, and what it asks is inside the seal: the real method, its
//!   parameters, an id and the time. So a relay cannot make a read into a stop, and a
//!   request that comes twice is done once ([`Relay::ask`]).
//!
//! No relay is suggested anywhere. The person who pairs types an address.

mod keys;
mod push;
mod wire;

use crate::session_list::Sessions;
use anyhow::{bail, ensure, Context, Result};
use futures_util::{SinkExt as _, StreamExt as _};
use keys::{Key, PublicKey, SecretKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;
use wire::Packet;

/// How long a pairing code can be scanned.
const CODE_LIVES: Duration = Duration::from_secs(5 * 60);
/// Between two questions to the relay whether a phone answered the code.
const POLL: Duration = Duration::from_secs(2);
const DIAL: Duration = Duration::from_secs(15);
/// Between two tries at a relay that is away: twice as long each time, to the second.
const AGAIN: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(30));
/// A connection that lasted this long was a good one, and the next wait is short again.
const GOOD: Duration = Duration::from_secs(60);
/// The relay calls a machine away when it says nothing for a while.
const ALIVE: Duration = Duration::from_secs(20);
/// Between two revisions told to the relay. Each is a write in its database and a message
/// to every phone, and [`Sessions`] moves up to twice a second.
const TELL: Duration = Duration::from_secs(2);
/// For the relay's answer to a revision.
const TOLD: Duration = Duration::from_secs(30);
/// How far the clocks may be apart, and so how old a request can be.
const CLOCKS: Duration = Duration::from_secs(10 * 60);
/// A relay closes the connection on a message of 1,000,000 bytes.
const ANSWER_MAX: usize = 950_000;
/// A longer answer is a read, and a read may run again. What changes something says little.
const KEPT_MAX: usize = 4_096;
/// The one method, behind this machine's id.
const METHOD: &str = "orchd";

/// `relay.json` in the root config dir: this host's place on a relay. Private, because it
/// holds the key. Not Happy's `~/.happy`, so it works for people without that.
#[derive(Serialize, Deserialize)]
struct Paired {
    /// What this host dials.
    url: String,
    /// What a phone dials. They differ where the host has a short way to the relay.
    public_url: String,
    /// What the relay knows the account by.
    token: String,
    machine: Uuid,
    #[serde(with = "as_base64")]
    account: Key,
    #[serde(with = "as_base64")]
    key: Key,
}

mod as_base64 {
    use super::keys;
    use serde::{de::Error as _, Deserialize as _, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(key: &keys::Key, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&keys::base64(key))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<keys::Key, D::Error> {
        keys::from_base64(&String::deserialize(from)?)
            .and_then(|k| k.try_into().ok())
            .ok_or_else(|| D::Error::custom("not a key"))
    }
}

/// A code on the screen.
struct Offer {
    url: String,
    public_url: String,
    key: SecretKey,
    secret: Key,
    until: Instant,
}

#[derive(Clone)]
enum Now {
    Off,
    Pairing(Arc<Offer>),
    Paired(Arc<Paired>),
}

/// The connection, for the settings.
#[derive(Default)]
struct Link {
    online: bool,
    /// Why not, or why the last code did not become a pairing.
    why: Option<String>,
}

/// What the settings draw.
#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum View {
    Off {
        why: Option<String>,
    },
    Pairing {
        url: String,
        /// The text of the code, for a phone that cannot scan.
        link: String,
        code: Code,
        why: Option<String>,
    },
    Paired {
        url: String,
        public_url: String,
        online: bool,
        why: Option<String>,
    },
}

/// A QR code: `path` draws its dark squares in a field of `size` by `size`.
#[derive(Serialize)]
struct Code {
    size: i32,
    path: String,
}

/// What a phone seals: see the module's own comment for why all of it is inside.
#[derive(Deserialize)]
struct Request {
    id: Uuid,
    /// By the phone's clock, in milliseconds.
    at: u64,
    method: String,
    #[serde(default)]
    params: Value,
}

/// A request that came, and its answer once there is one.
struct Asked {
    came: Instant,
    answer: watch::Receiver<Option<Arc<Value>>>,
}

pub struct Relay {
    sessions: Arc<Sessions>,
    /// `relay.json`, or `None` where there is no config dir.
    file: Option<PathBuf>,
    now: watch::Sender<Now>,
    link: Mutex<Link>,
    asked: Mutex<HashMap<Uuid, Asked>>,
    push: push::Push,
}

impl Relay {
    /// `dir` is the root config dir, which is the host's.
    pub fn new(sessions: Arc<Sessions>, dir: Option<PathBuf>) -> Self {
        Self {
            sessions,
            push: push::Push::new(dir.as_ref().map(|dir| dir.join("push.json"))),
            file: dir.map(|dir| dir.join("relay.json")),
            now: watch::Sender::new(Now::Off),
            link: Mutex::default(),
            asked: Mutex::default(),
        }
    }

    /// Be on the relay this host is paired with, and notify its phone, until this is dropped.
    pub async fn run(self: Arc<Self>) {
        tokio::join!(self.clone().follow(), self.push.watch(&self.sessions));
    }

    /// Somebody is at this desktop, or its window lost the focus.
    pub fn desk(&self, here: bool) {
        self.push.desk(here);
    }

    async fn follow(self: Arc<Self>) {
        // Without one the first TLS connection panics. An error says there is one already.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let file = self.file.clone();
        let read = orchd::proc::run_blocking("reading the relay's file", || file.map(load));
        match read.await.map(Option::transpose) {
            Ok(Ok(Some(Some(paired)))) => self.set(Now::Paired(Arc::new(paired)), None),
            Ok(Ok(_)) => {}
            // Left where it is: a new pairing replaces it.
            Ok(Err(e)) | Err(e) => {
                tracing::error!("the pairing with the relay could not be read: {e:#}");
                self.set(
                    Now::Off,
                    Some(format!("the pairing could not be read: {e:#}")),
                );
            }
        }
        let mut changed = self.now.subscribe();
        loop {
            let now = changed.borrow_and_update().clone();
            let next = tokio::select! {
                next = self.be(&now) => next,
                _ = changed.changed() => continue,
            };
            // Outside the select, so a press on Cancel cannot leave a file behind.
            match self.keep(next).await {
                Ok(paired) => self.set(Now::Paired(paired), None),
                Err(e) => self.set(Now::Off, Some(format!("{e:#}"))),
            }
        }
    }

    /// Only a code ends by itself.
    async fn be(self: &Arc<Self>, now: &Now) -> Result<Paired> {
        match now {
            Now::Off => std::future::pending().await,
            Now::Pairing(offer) => self.wait_for_a_phone(offer).await,
            Now::Paired(paired) => self.stay(paired).await,
        }
    }

    async fn keep(&self, next: Result<Paired>) -> Result<Arc<Paired>> {
        let paired = Arc::new(next?);
        let (keep, file) = (paired.clone(), self.file()?);
        orchd::proc::run_blocking("writing the relay's file", move || {
            orchd::atomic::write_private(&file, &serde_json::to_vec_pretty(&*keep)?)
        })
        .await??;
        Ok(paired)
    }

    fn set(&self, now: Now, why: Option<String>) {
        *self.link() = Link { online: false, why };
        self.now.send_replace(now);
    }

    /// Put a code on the screen. `public_url` is for a phone, when it needs another address.
    pub fn pair(&self, url: &str, public_url: Option<&str>) -> Result<()> {
        ensure!(
            !matches!(*self.now.borrow(), Now::Paired(_)),
            "this desktop is paired already; unpair it first"
        );
        let url = address(url)?;
        let public_url = match public_url.map(str::trim).filter(|u| !u.is_empty()) {
            Some(public) => address(public)?,
            None => url.clone(),
        };
        // A page served over HTTPS cannot call plain HTTP, and the phone's app is one.
        ensure!(
            public_url.starts_with("https://") || is_loopback(&public_url),
            "a phone needs an https address; give it one of its own if this desktop uses another"
        );
        let offer = Offer {
            url,
            public_url,
            key: SecretKey::from(keys::random::<32>()?),
            secret: keys::random()?,
            until: Instant::now() + CODE_LIVES,
        };
        self.set(Now::Pairing(Arc::new(offer)), None);
        Ok(())
    }

    /// Take the code away, or end the pairing: the key here, and the machine on the relay.
    pub async fn unpair(&self) -> Result<()> {
        let now = self.now.borrow().clone();
        let file = self.file()?;
        orchd::proc::run_blocking("removing the relay's file", || remove(file)).await??;
        self.push.forget().await?;
        self.set(Now::Off, None);
        let Now::Paired(paired) = now else {
            return Ok(());
        };
        orchd::proc::run_blocking("leaving the relay", move || {
            let path = format!("/v1/machines/{}", paired.machine);
            http("DELETE", &paired.url, &path, Some(&paired.token), None)
        })
        .await?
        .context("unpaired here, but the relay still lists this desktop")?;
        Ok(())
    }

    pub fn is_paired(&self) -> bool {
        matches!(*self.now.borrow(), Now::Paired(_))
    }

    pub fn view(&self) -> Result<Value> {
        let now = self.now.borrow().clone();
        let (online, why) = {
            let link = self.link();
            (link.online, link.why.clone())
        };
        let view = match now {
            Now::Off => View::Off { why },
            Now::Pairing(offer) => View::Pairing {
                url: offer.url.clone(),
                link: offer.link(),
                code: qr(&offer.link())?,
                why,
            },
            Now::Paired(paired) => View::Paired {
                url: paired.url.clone(),
                public_url: paired.public_url.clone(),
                online,
                why,
            },
        };
        Ok(serde_json::to_value(view)?)
    }

    async fn wait_for_a_phone(&self, offer: &Arc<Offer>) -> Result<Paired> {
        let key = keys::base64(offer.key.public_key().as_bytes());
        let body = json!({ "publicKey": key, "supportsV2": true });
        while Instant::now() < offer.until {
            let (url, body) = (offer.url.clone(), body.clone());
            let said = orchd::proc::run_blocking("asking the relay for a phone", move || {
                http("POST", &url, "/v1/auth/request", None, Some(&body))
            })
            .await?;
            match said {
                Ok(said) if said["state"] == "authorized" => return offer.accept(&said),
                // The code is on the relay from here, and a phone can answer it.
                Ok(_) => self.link().why = None,
                Err(e) => self.link().why = Some(format!("{e:#}")),
            }
            tokio::time::sleep(POLL).await;
        }
        bail!("no phone scanned the code in time")
    }

    async fn stay(self: &Arc<Self>, paired: &Arc<Paired>) -> Result<Paired> {
        let mut wait = AGAIN.0;
        let mut logged = false;
        loop {
            let since = Instant::now();
            let why = match self.connect(paired).await {
                Ok(()) => "the relay closed the connection".to_string(),
                Err(e) => format!("{e:#}"),
            };
            if std::mem::take(&mut self.link().online) {
                logged = false;
            }
            self.link().why = Some(why.clone());
            // Once for an outage, or a relay that stays away fills the log.
            if !std::mem::replace(&mut logged, true) {
                tracing::warn!("off the relay: {why}");
            }
            if since.elapsed() > GOOD {
                wait = AGAIN.0;
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(AGAIN.1);
        }
    }

    /// One connection, for as long as it lasts.
    async fn connect(self: &Arc<Self>, paired: &Arc<Paired>) -> Result<()> {
        // Each time, and not at the pairing alone: it is a read when the machine is there,
        // and it brings back one that the relay lost.
        let me = paired.clone();
        let mut version =
            orchd::proc::run_blocking("registering this desktop", move || me.register()).await??;
        let url = paired.url.replacen("http", "ws", 1);
        let url = format!("{url}/v1/updates/?EIO=4&transport=websocket");
        let (mut socket, _) = tokio::time::timeout(DIAL, tokio_tungstenite::connect_async(url))
            .await
            .context("the relay did not answer")??;

        let mut list = self.sessions.subscribe();
        let (answers, mut answered) = mpsc::unbounded_channel::<String>();
        let mut silence = DIAL;
        let mut heard = tokio::time::Instant::now();
        let mut alive = tokio::time::interval(ALIVE);
        let mut online = false;
        // The revision: what the relay has, what is on its way, and when to do something.
        let (mut told, mut telling) = (None, None);
        let mut tell_at = heard;
        loop {
            let rev = list.borrow_and_update().rev;
            let due = online && (telling.is_some() || told != Some(rev));
            let out = tokio::select! {
                message = socket.next() => {
                    heard = tokio::time::Instant::now();
                    let text = match message {
                        None => return Ok(()),
                        Some(message) => match message? {
                            Message::Text(text) => text,
                            _ => continue,
                        }
                    };
                    match wire::read(&text) {
                        Packet::Open(quiet) => {
                            silence = quiet;
                            wire::connect(&json!({
                                "token": paired.token,
                                "clientType": "machine-scoped",
                                "machineId": paired.machine,
                            }))
                        }
                        Packet::Ping => wire::PONG.into(),
                        Packet::Connected => {
                            let method = format!("{}:{METHOD}", paired.machine);
                            wire::event(None, "rpc-register", &json!({ "method": method }))
                        }
                        Packet::Refused(why) => bail!("the relay refused this desktop: {why}"),
                        Packet::Close => return Ok(()),
                        Packet::Event { name, .. } if name == "rpc-registered" => {
                            online = true;
                            *self.link() = Link { online, why: None };
                            tracing::info!("on the relay");
                            continue;
                        }
                        Packet::Event { id: Some(id), name, arg } if name == "rpc-request" => {
                            let (me, key, answers) = (self.clone(), paired.key, answers.clone());
                            tokio::spawn(async move {
                                let sealed = me.answer(&arg["params"], &key).await;
                                let _ = answers.send(wire::answer(id, &sealed));
                            });
                            continue;
                        }
                        Packet::Answer { arg, .. } => {
                            let Some(sent) = telling.take() else { continue };
                            match arg["result"].as_str() {
                                Some("success") => told = Some(sent),
                                Some("version-mismatch") => {}
                                _ => bail!("the relay did not take the revision: {arg}"),
                            }
                            version = arg["version"].as_u64().unwrap_or_default();
                            tell_at = tokio::time::Instant::now() + TELL;
                            continue;
                        }
                        Packet::Event { .. } | Packet::Other => continue,
                    }
                }
                Some(answer) = answered.recv() => answer,
                _ = alive.tick(), if online => {
                    let now = orchd::sender::ms(SystemTime::now());
                    wire::event(None, "machine-alive", &json!({ "machineId": paired.machine, "time": now }))
                }
                _ = tokio::time::sleep_until(tell_at), if due => {
                    ensure!(telling.is_none(), "the relay did not answer a revision");
                    telling = Some(rev);
                    tell_at = tokio::time::Instant::now() + TOLD;
                    wire::event(Some(0), "machine-update-state", &json!({
                        "machineId": paired.machine,
                        "daemonState": keys::seal(&json!({ "rev": rev }), &paired.key)?,
                        "expectedVersion": version,
                    }))
                }
                _ = list.changed() => continue,
                _ = tokio::time::sleep_until(heard + silence) => bail!("the relay went silent"),
            };
            // Nothing else is looked at meanwhile, the silence of a dead connection neither.
            tokio::time::timeout(DIAL, socket.send(Message::Text(out)))
                .await
                .context("the relay took nothing more")??;
        }
    }

    /// The sealed answer to a sealed request. It names the request's id, so a relay cannot
    /// give one phone the answer to something else.
    async fn answer(self: &Arc<Self>, sealed: &Value, key: &Key) -> Value {
        let request = sealed
            .as_str()
            .and_then(|s| keys::open(s, key))
            .and_then(|v| serde_json::from_value::<Request>(v).ok());
        let answer = match request {
            Some(request) => {
                let id = request.id;
                let mut answer = (*self.ask(request).await).clone();
                answer["id"] = json!(id);
                answer
            }
            None => json!({ "error": "this desktop could not read that request" }),
        };
        let seal = |v: &Value| keys::seal(v, key).unwrap_or_default();
        let sealed = seal(&answer);
        if sealed.len() <= ANSWER_MAX {
            return sealed.into();
        }
        seal(&json!({ "id": answer["id"], "error": "the answer is too long for a phone" })).into()
    }

    /// Do what a phone asked, once for each id. A phone that lost its connection asks again
    /// with the same id and gets the same answer, and a relay that repeats a request gets
    /// nothing done.
    async fn ask(self: &Arc<Self>, request: Request) -> Arc<Value> {
        let now = orchd::sender::ms(SystemTime::now());
        if u128::from(now.abs_diff(request.at)) > CLOCKS.as_millis() {
            let why = "the clocks of this phone and the desktop are more than 10 minutes apart";
            return Arc::new(json!({ "error": why }));
        }
        let (done, first) = watch::channel(None);
        let mut answer = {
            let mut asked = self.asked();
            // A request from a clock that is ahead stays good for twice as long.
            asked.retain(|_, a| a.came.elapsed() < CLOCKS * 2);
            match asked.get(&request.id) {
                Some(before) => before.answer.clone(),
                None => {
                    let came = Instant::now();
                    let answer = first.clone();
                    asked.insert(request.id, Asked { came, answer });
                    // Its own task: it goes on when the connection it came over ends.
                    tokio::spawn(self.clone().carry_out(request, done));
                    first
                }
            }
        };
        let answer = answer.wait_for(Option::is_some).await;
        answer
            .ok()
            .and_then(|a| a.clone())
            .unwrap_or_else(|| Arc::new(json!({ "error": "the desktop failed on that request" })))
    }

    async fn carry_out(self: Arc<Self>, request: Request, done: watch::Sender<Option<Arc<Value>>>) {
        let Request {
            id, method, params, ..
        } = request;
        if method == "orchd.thread" {
            self.push.read(&params["session"]);
        }
        let said = match self.push.call(&method, &params).await {
            Some(said) => said,
            None => crate::phone::call(&self.sessions, &method, params).await,
        };
        let answer = match said {
            Ok(ok) => json!({ "ok": ok }),
            Err(why) => json!({ "error": why }),
        };
        if answer.to_string().len() > KEPT_MAX {
            self.asked().remove(&id);
        }
        done.send_replace(Some(Arc::new(answer)));
    }

    fn file(&self) -> Result<PathBuf> {
        self.file
            .clone()
            .context("there is no config dir to keep the pairing in")
    }

    /// Both survive a panic under them, for the reason `host::locked` gives.
    fn link(&self) -> MutexGuard<'_, Link> {
        self.link.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn asked(&self) -> MutexGuard<'_, HashMap<Uuid, Asked>> {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Offer {
    /// What the code says. Nothing opens this by itself: the phone's app scans it.
    fn link(&self) -> String {
        format!(
            "orchd:pair?key={}&secret={}&relay={}",
            keys::base64url(self.key.public_key().as_bytes()),
            keys::base64url(&self.secret),
            self.public_url,
        )
    }

    /// The relay says a phone answered. `0`, the account's public key, and the secret of
    /// the code, all sealed for the key in the code.
    fn accept(&self, said: &Value) -> Result<Paired> {
        let token = said["token"].as_str().context("the relay gave no token")?;
        let account = said["response"]
            .as_str()
            .and_then(keys::from_base64)
            .and_then(|sealed| keys::open_box(&sealed, &self.key))
            .and_then(|plain| {
                let (head, secret) = plain.split_at_checked(33)?;
                let (version, account) = head.split_first()?;
                (*version == 0 && secret == self.secret).then(|| account.try_into().ok())?
            })
            .context("what answered did not scan this code, so nothing is paired")?;
        Ok(Paired {
            url: self.url.clone(),
            public_url: self.public_url.clone(),
            token: token.to_string(),
            machine: Uuid::new_v4(),
            account,
            key: keys::random()?,
        })
    }
}

impl Paired {
    /// Put this machine on the relay, unless it is there. The version its state is at.
    fn register(&self) -> Result<u64> {
        let about = json!({ "name": host_name(), "orchd": env!("CARGO_PKG_VERSION") });
        let body = json!({
            "id": self.machine,
            "metadata": keys::seal(&about, &self.key)?,
            "dataEncryptionKey": keys::wrap(&self.key, &PublicKey::from(self.account))?,
        });
        let token = Some(self.token.as_str());
        let said = http("POST", &self.url, "/v1/machines", token, Some(&body))?;
        said["machine"]["daemonStateVersion"]
            .as_u64()
            .context("the relay did not answer with this machine")
    }
}

fn load<T: serde::de::DeserializeOwned>(file: PathBuf) -> Result<Option<T>> {
    match std::fs::read(file) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn remove(file: PathBuf) -> Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// An address as a person types it, without the slash at the end.
fn address(typed: &str) -> Result<String> {
    let typed = typed.trim();
    let url = if typed.contains("://") {
        typed.to_string()
    } else {
        format!("https://{typed}")
    };
    let url = url.trim_end_matches('/').to_string();
    let uri = url.parse::<axum::http::Uri>();
    let good = uri.is_ok_and(|u| {
        matches!(u.scheme_str(), Some("http" | "https"))
            && u.authority().is_some_and(|a| !a.as_str().contains('@'))
            && u.query().is_none()
    });
    // `&` and `#` have a meaning in the code's text.
    ensure!(
        good && !url.contains(['&', '#']),
        "that is not the address of a relay"
    );
    Ok(url)
}

fn is_loopback(url: &str) -> bool {
    let host = url
        .parse::<axum::http::Uri>()
        .ok()
        .and_then(|u| u.host().map(str::to_string));
    matches!(host.as_deref(), Some("127.0.0.1" | "localhost"))
}

/// What a phone calls this desktop. Blocking.
fn host_name() -> String {
    let argv = ["uname", "-n"].map(String::from);
    let said = orchd::proc::run_bounded(std::path::Path::new("/"), 5, &argv, "uname");
    let name = said
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string());
    name.filter(|n| !n.is_empty())
        .unwrap_or_else(|| "desktop".into())
}

fn qr(text: &str) -> Result<Code> {
    let code = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium)
        .map_err(|_| anyhow::anyhow!("the relay's address is too long for a code"))?;
    let size = code.size();
    let mut path = String::new();
    for y in 0..size {
        for x in (0..size).filter(|x| code.get_module(*x, y)) {
            path.push_str(&format!("M{x} {y}h1v1h-1z"));
        }
    }
    Ok(Code { size, path })
}

/// One request to the relay, with `curl` as for every other server this app calls. The token
/// and the body are on stdin, because every user of the machine can read an argv.
fn http(
    verb: &str,
    base: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> Result<Value> {
    let mut config = String::new();
    let mut option = |name: &str, value: &str| {
        let value = value.replace('\\', "\\\\").replace('"', "\\\"");
        config.push_str(&format!("{name} = \"{value}\"\n"));
    };
    option("request", verb);
    if let Some(token) = token {
        option("header", &format!("Authorization: Bearer {token}"));
    }
    if let Some(body) = body {
        option("header", "Content-Type: application/json");
        option("data-raw", &body.to_string());
    }
    let argv = [
        "curl",
        "-sS",
        "--max-time",
        "10",
        "-w",
        "\\n%{http_code}",
        "--config",
        "-",
        &format!("{base}{path}"),
    ]
    .map(String::from);
    let out = orchd::proc::run_bounded_with_input(
        std::path::Path::new("/"),
        20,
        &argv,
        "the relay",
        Some(config.into_bytes()),
        &[],
        None,
    )?;
    let said = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        bail!("the relay cannot be reached: {}", why.trim());
    }
    let (body, status) = said.rsplit_once('\n').unwrap_or(("", &said));
    let json: Value = serde_json::from_str(body).unwrap_or_default();
    if status != "200" {
        let why = json["error"].as_str().unwrap_or("no reason given");
        bail!("the relay answered {status}: {why}");
    }
    ensure!(!json.is_null(), "what answers at {base} is not a relay");
    Ok(json)
}

#[cfg(test)]
mod tests;
