use super::*;
use axum::extract::ws::{self, WebSocketUpgrade};
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};

fn offer() -> Offer {
    Offer {
        url: "http://127.0.0.1:1".into(),
        public_url: "https://relay.example".into(),
        key: SecretKey::from([5; 32]),
        secret: [6; 32],
        until: Instant::now(),
    }
}

fn said(plain: &[u8], to: &Offer) -> Value {
    let sealed = keys::seal_box(plain, &to.key.public_key()).unwrap();
    json!({ "state": "authorized", "token": "t", "response": keys::base64(&sealed) })
}

#[test]
fn only_what_saw_the_code_is_paired() {
    let offer = offer();
    let good = [&[0][..], &[8; 32], &[6; 32]].concat();
    assert_eq!(offer.accept(&said(&good, &offer)).unwrap().account, [8; 32]);

    // What a relay can make by itself: it has the key from the request, not the secret.
    let happys_own = &good[..33];
    let guessed = [&[0][..], &[8; 32], &[7; 32]].concat();
    let other_format = [&[1][..], &[8; 32], &[6; 32]].concat();
    for plain in [happys_own, &guessed, &other_format, &[]] {
        assert!(offer.accept(&said(plain, &offer)).is_err(), "{plain:?}");
    }
    assert!(offer
        .accept(&json!({ "token": "t", "response": "AA" }))
        .is_err());
}

#[test]
fn an_address_is_what_a_person_types() {
    for (typed, url) in [
        ("relay.example", "https://relay.example"),
        (" https://relay.example/ ", "https://relay.example"),
        ("http://10.0.0.2:3005", "http://10.0.0.2:3005"),
        ("relay.example/happy/", "https://relay.example/happy"),
    ] {
        assert_eq!(address(typed).unwrap(), url);
    }
    for typed in [
        "",
        "https://",
        "ftp://relay.example",
        "a b",
        "https://me:pw@relay.example",
        "relay.example?x=1",
        "relay.example#x",
    ] {
        assert!(address(typed).is_err(), "{typed}");
    }
}

#[test]
fn a_phone_gets_an_https_address_or_the_desktop_says_so() {
    let relay = Relay::new(Arc::default(), None);
    assert!(relay.pair("http://10.0.0.2:3005", None).is_err());
    assert!(relay
        .pair("http://10.0.0.2:3005", Some("http://x"))
        .is_err());
    relay
        .pair("http://10.0.0.2:3005", Some("relay.example"))
        .unwrap();
    let view = relay.view().unwrap();
    assert_eq!(view["state"], "pairing");
    let link = view["link"].as_str().unwrap();
    assert!(link.ends_with("&relay=https://relay.example"), "{link}");
}

fn request(id: Uuid, at: u64, method: &str) -> Value {
    json!({ "id": id, "at": at, "method": method, "params": {} })
}

#[tokio::test]
async fn a_request_is_done_once_and_its_answer_names_it() {
    let relay = Arc::new(Relay::new(Arc::default(), None));
    let key = [4; 32];
    let now = orchd::sender::ms(SystemTime::now());
    let ask = |sealed: Value| {
        let relay = relay.clone();
        async move {
            let answer = relay.answer(&sealed, &key).await;
            keys::open(answer.as_str().unwrap(), &key).unwrap()
        }
    };
    let sealed = |v: Value| Value::from(keys::seal(&v, &key).unwrap());

    let id = Uuid::new_v4();
    let first = ask(sealed(request(id, now, "orchd.snapshot"))).await;
    assert_eq!(first["id"], json!(id));
    assert_eq!(first["ok"]["checkouts"], json!([]));
    // The same id with other words: what was done stands.
    let again = ask(sealed(request(id, now, "orchd.shell"))).await;
    assert_eq!(again, first);
    let other = ask(sealed(request(Uuid::new_v4(), now, "orchd.shell"))).await;
    assert!(other["error"].as_str().unwrap().contains("does not know"));

    let old = now - 11 * 60 * 1000;
    let late = ask(sealed(request(Uuid::new_v4(), old, "orchd.snapshot"))).await;
    assert!(late["error"].as_str().unwrap().contains("clocks"));
    for junk in [Value::Null, json!("AAAA"), sealed(json!({ "rev": 1 }))] {
        assert!(ask(junk).await["error"].is_string());
    }
}

/// A relay with one account and no crypto of its own. What the real one does with the same
/// host is `tools/e2e/relay.mjs`.
#[derive(Default)]
struct Fake {
    /// The answer to a pairing request.
    approval: Mutex<Option<Value>>,
    /// The machine as it was registered, and its state with the version.
    machine: Mutex<Option<Value>>,
    state: Mutex<(u64, Option<String>)>,
    refuse: std::sync::atomic::AtomicBool,
    /// The open connection, to call the host on, and the host's answers.
    host: Mutex<Option<mpsc::UnboundedSender<String>>>,
    answers: Mutex<Vec<Value>>,
}

impl Fake {
    async fn serve() -> (Arc<Self>, String) {
        let fake = Arc::<Self>::default();
        let app = Router::new()
            .route(
                "/v1/auth/request",
                post(|State(f): State<Arc<Fake>>| async move {
                    let approval = f.approval.lock().unwrap().clone();
                    Json(approval.unwrap_or_else(|| json!({ "state": "requested" })))
                }),
            )
            .route(
                "/v1/machines",
                post(
                    |State(f): State<Arc<Fake>>, Json(m): Json<Value>| async move {
                        *f.machine.lock().unwrap() = Some(m);
                        let version = f.state.lock().unwrap().0;
                        Json(json!({ "machine": { "daemonStateVersion": version } }))
                    },
                ),
            )
            .route(
                "/v1/updates/",
                get(|State(f): State<Arc<Fake>>, up: WebSocketUpgrade| async {
                    up.on_upgrade(|socket| f.talk(socket))
                }),
            )
            .with_state(fake.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        crate::serving::spawn("a fake relay", listener, app);
        (fake, url)
    }

    async fn talk(self: Arc<Self>, mut socket: ws::WebSocket) {
        let (to_host, mut calls) = mpsc::unbounded_channel();
        *self.host.lock().unwrap() = Some(to_host);
        let open = r#"0{"sid":"s","pingInterval":15000,"pingTimeout":45000}"#;
        socket.send(ws::Message::Text(open.into())).await.unwrap();
        loop {
            let out = tokio::select! {
                Some(call) = calls.recv() => call,
                got = socket.recv() => {
                    let Some(Ok(ws::Message::Text(text))) = got else { return };
                    if text.starts_with("40") {
                        if self.refuse.load(std::sync::atomic::Ordering::Relaxed) {
                            r#"44{"message":"Invalid authentication token"}"#.into()
                        } else {
                            r#"40{"sid":"s"}"#.into()
                        }
                    } else {
                        match self.hear(&text) {
                            Some(out) => out,
                            None => continue,
                        }
                    }
                }
            };
            if socket.send(ws::Message::Text(out)).await.is_err() {
                return;
            }
        }
    }

    fn hear(&self, text: &str) -> Option<String> {
        match wire::read(text) {
            Packet::Event { name, arg, .. } if name == "rpc-register" => {
                Some(wire::event(None, "rpc-registered", &arg))
            }
            Packet::Event { id, name, arg } if name == "machine-update-state" => {
                let mut state = self.state.lock().unwrap();
                let fits = arg["expectedVersion"] == state.0;
                if fits {
                    *state = (state.0 + 1, arg["daemonState"].as_str().map(str::to_string));
                }
                let result = if fits { "success" } else { "version-mismatch" };
                Some(wire::answer(
                    id?,
                    &json!({ "result": result, "version": state.0 }),
                ))
            }
            Packet::Answer { arg, .. } => {
                self.answers.lock().unwrap().push(arg);
                None
            }
            _ => None,
        }
    }

    /// The machine key, which only the account can open.
    fn key(&self, account: &SecretKey) -> Option<Key> {
        let machine = self.machine.lock().unwrap();
        let wrapped = machine.as_ref()?["dataEncryptionKey"].as_str()?.to_string();
        let wrapped = keys::from_base64(&wrapped)?;
        keys::open_box(wrapped.get(1..)?, account)?.try_into().ok()
    }

    fn rev(&self, key: &Key) -> Option<u64> {
        let state = self.state.lock().unwrap();
        keys::open(state.1.as_ref()?, key)?["rev"].as_u64()
    }
}

async fn until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    for _ in 0..1000 {
        if let Some(found) = ready() {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scanned_code_becomes_a_desktop_that_answers_and_stays_one() {
    let dir = std::env::temp_dir().join(format!("orchd-relay-{}", Uuid::new_v4()));
    let (fake, url) = Fake::serve().await;
    let sessions = Arc::<Sessions>::default();
    let following = tokio::spawn(sessions.clone().run());
    let relay = Arc::new(Relay::new(sessions.clone(), Some(dir.clone())));
    let running = tokio::spawn(relay.clone().run());
    relay.pair(&url, None).unwrap();

    let account = SecretKey::from([8; 32]);
    let Now::Pairing(offer) = relay.now.borrow().clone() else {
        panic!("no code")
    };
    let plain = [&[0][..], account.public_key().as_bytes(), &offer.secret].concat();
    *fake.approval.lock().unwrap() = Some(said(&plain, &offer));
    let online = |relay: &Relay| {
        let view = relay.view().unwrap();
        (view["online"] == true).then_some(())
    };
    until("the desktop on the relay", || online(&relay)).await;
    let key = fake.key(&account).expect("the key opens for the account");
    let first = until("a revision", || fake.rev(&key)).await;
    assert_eq!(first, sessions.list().rev);

    // A version this host does not know of, and then a list that moved.
    fake.state.lock().unwrap().0 += 5;
    sessions.set_checkouts(vec![crate::session_list::At {
        path: "/one".into(),
        name: "one".into(),
        port: 1,
        token: "t".into(),
        live: false,
        badge: Default::default(),
    }]);
    until("the next revision", || {
        fake.rev(&key).filter(|rev| *rev > first)
    })
    .await;

    let now = orchd::sender::ms(SystemTime::now());
    let ask = keys::seal(&request(Uuid::new_v4(), now, "orchd.snapshot"), &key).unwrap();
    let call = wire::event(
        Some(3),
        "rpc-request",
        &json!({ "method": "x", "params": ask }),
    );
    fake.host
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .send(call)
        .unwrap();
    let answer = until("an answer", || fake.answers.lock().unwrap().pop()).await;
    let answer = keys::open(answer.as_str().unwrap(), &key).unwrap();
    assert_eq!(answer["ok"]["checkouts"][0]["name"], "one");

    // The next start of the app has the file and no code.
    running.abort();
    let mode = {
        use std::os::unix::fs::PermissionsExt as _;
        let file = std::fs::metadata(dir.join("relay.json")).unwrap();
        file.permissions().mode() & 0o777
    };
    assert_eq!(mode, 0o600);
    fake.refuse
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let relay = Arc::new(Relay::new(sessions, Some(dir.clone())));
    let running = tokio::spawn(relay.clone().run());
    let why = until("the refusal", || {
        relay.view().unwrap()["why"].as_str().map(str::to_string)
    })
    .await;
    assert!(why.contains("Invalid authentication token"), "{why}");
    fake.refuse
        .store(false, std::sync::atomic::Ordering::Relaxed);
    until("the same desktop again", || online(&relay)).await;
    assert_eq!(fake.key(&account), Some(key));
    assert!(relay.pair(&url, None).is_err(), "paired already");

    running.abort();
    following.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
