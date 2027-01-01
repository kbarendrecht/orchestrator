use super::*;
use crate::session_list::Said;

/// The example in RFC 8291, appendix A.
#[test]
fn a_message_is_sealed_as_the_standard_does_it() {
    let bytes = |s: &str| keys::from_base64url(s).unwrap();
    let phone = Phone {
        endpoint: "https://push.example/1".into(),
        p256dh: "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkN\
                 toIAiw4"
            .into(),
        auth: "BTBZMqHH6r4Tts7J_aSIgg".into(),
    };
    let once = bytes("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw");
    let once = PrivateKey::from_private_key(&ECDH_P256, &once).unwrap();
    let salt = bytes("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
    let plain = b"When I grow up, I want to be a watermelon";
    let sealed = phone.seal_with(plain, &once, salt).unwrap();
    assert_eq!(
        keys::base64url(&sealed),
        "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27ml\
         mlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPT\
         pK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
    );
}

#[test]
fn an_address_is_a_push_services_and_not_a_shells() {
    let phone = |endpoint: &str, auth: &str| Phone {
        endpoint: endpoint.into(),
        p256dh: keys::base64url(&[&[4][..], &[1; 64]].concat()),
        auth: auth.into(),
    };
    let auth = keys::base64url(&[0; 16]);
    assert!(phone("https://push.example/1?a=b", &auth).check().is_ok());
    for endpoint in [
        "http://push.example/1",
        "file:///etc/passwd",
        "https://push.example/\noutput = x",
        "",
    ] {
        assert!(phone(endpoint, &auth).check().is_err(), "{endpoint:?}");
    }
    assert!(phone("https://push.example/1", "AAAA").check().is_err());
}

fn row(id: u128, state: Value) -> Row {
    serde_json::from_value(json!({
        "id": Uuid::from_u128(id), "workspace": "w", "branch": null, "title": "Fix it", "name": null,
        "agent": "claude", "state": state, "killed": null, "asleep": false, "interaction": null,
        "asking": null, "wants": null, "queue": { "waiting": false }, "refine": null, "review": null,
        "pass": null, "pr": null, "prs": [], "inbox": 0, "draft": 0,
    }))
    .unwrap()
}

fn list(live: bool, sessions: Vec<Row>) -> List {
    let project = Project {
        path: "/one".into(),
        name: "one".into(),
        live,
        badge: Default::default(),
        said: Said {
            sessions,
            ..Said::default()
        },
    };
    List {
        rev: 1,
        checkouts: vec![project],
    }
}

fn turn(reason: &str, since: u64) -> Value {
    json!({ "state": "your_turn", "since": since, "reason": reason })
}

#[test]
fn a_session_is_news_once_when_it_stops() {
    let working = || json!({ "state": "working" });
    let mut seen = HashMap::new();
    let mut news = |live: bool, state: Value| turned(&mut seen, &list(live, vec![row(1, state)]));

    let none = Vec::new();
    assert_eq!(
        news(true, turn("turn_complete", 1)),
        none,
        "it was so already"
    );
    assert_eq!(news(true, working()), none);
    assert_eq!(news(true, turn("turn_complete", 2)).len(), 1);
    assert_eq!(
        news(true, turn("turn_complete", 2)),
        none,
        "and says it once"
    );

    // A restart of the daemon: the turn did not end again, and the time may differ.
    assert_eq!(news(false, working()), none);
    assert_eq!(news(true, json!({ "state": "starting" })), none);
    assert_eq!(news(true, turn("turn_complete", 3)), none);

    assert_eq!(news(true, working()), none);
    assert_eq!(
        news(true, turn("interrupted", 4)),
        none,
        "you did that yourself"
    );
    assert_eq!(news(true, working()), none);
    assert_eq!(news(true, turn("needs_permission", 5)).len(), 1);
    assert_eq!(
        news(true, turn("asked_a_question", 6)).len(),
        1,
        "another wait"
    );
    assert_eq!(
        news(true, json!({ "state": "error", "message": "x" })).len(),
        1
    );
}

#[test]
fn a_question_is_one_wait_over_a_restart_and_an_agent_that_waits_is_not_done() {
    let mut seen = HashMap::new();
    let mut news = |r: Row| turned(&mut seen, &list(true, vec![r]));
    let asks = |id: u32| {
        let mut r = row(1, json!({ "state": "working" }));
        r.interaction = Some(json!({ "id": id }));
        r
    };
    news(row(1, json!({ "state": "working" })));
    assert_eq!(news(asks(1)).len(), 1);
    assert!(news(row(1, json!({ "state": "starting" }))).is_empty());
    assert!(news(asks(1)).is_empty());
    assert_eq!(news(asks(2)).len(), 1);

    let mut waits = row(1, turn("turn_complete", 9));
    waits.queue = json!({ "waiting": true });
    assert_eq!(wait_of(&waits), None, "for a child, and not for you");
    waits.refine = Some(json!({ "open": 2, "finished": false }));
    assert_eq!(wait_of(&waits).unwrap().words, "waits for your answers");
}

#[test]
fn a_notification_has_the_name_of_the_row() {
    let mut one = list(true, vec![]).checkouts.remove(0);
    let mut r = row(1, json!({ "state": "working" }));
    assert_eq!(name(&one, &r), "Fix it");
    r.title = None;
    assert_eq!(name(&one, &r), "w");
    r.pass = Some(json!({ "pr": 7, "command": "review" }));
    assert_eq!(name(&one, &r), "Review #7");
    one.said.prs = serde_json::from_value(json!([{
        "number": 7, "title": "Totals", "url": "", "is_draft": false, "mergeable": "", "checks": null,
        "workspace": null, "session": null,
    }]))
    .unwrap();
    assert_eq!(name(&one, &r), "Review #7 Totals");
}

/// A browser, with its push service: what was posted, and what it says to that.
#[derive(Default)]
struct Service {
    got: Mutex<Vec<(axum::http::HeaderMap, Vec<u8>)>>,
    gone: std::sync::atomic::AtomicBool,
}

impl Service {
    async fn serve() -> (std::sync::Arc<Self>, String) {
        let service = std::sync::Arc::<Self>::default();
        let take = |axum::extract::State(s): axum::extract::State<std::sync::Arc<Self>>,
                    headers: axum::http::HeaderMap,
                    body: axum::body::Bytes| async move {
            locked(&s.got).push((headers, body.to_vec()));
            if s.gone.load(std::sync::atomic::Ordering::Relaxed) {
                axum::http::StatusCode::GONE
            } else {
                axum::http::StatusCode::CREATED
            }
        };
        let app = axum::Router::new()
            .route("/to/1", axum::routing::post(take))
            .with_state(service.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/to/1", listener.local_addr().unwrap());
        crate::serving::spawn("a fake push service", listener, app);
        (service, url)
    }

    fn count(&self) -> usize {
        locked(&self.got).len()
    }
}

/// What a browser does with the body.
fn open(body: &[u8], mine: &PrivateKey, auth: &[u8]) -> Value {
    let (salt, rest) = body.split_at(16);
    let (theirs, sealed) = rest[5..].split_at(65);
    let public = mine.compute_public_key().unwrap();
    let info = [b"WebPush: info\0", public.as_ref(), theirs];
    let peer = UnparsedPublicKey::new(&ECDH_P256, theirs);
    let secret: [u8; 32] = agree(mine, peer, aws_lc_rs::error::Unspecified, |s| {
        derive(auth, s, &info)
    })
    .unwrap();
    let key: [u8; 16] = derive(salt, &secret, &[b"Content-Encoding: aes128gcm\0"]).unwrap();
    let nonce: [u8; 12] = derive(salt, &secret, &[b"Content-Encoding: nonce\0"]).unwrap();
    let mut sealed = sealed.to_vec();
    let plain = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &key).unwrap())
        .open_in_place(
            Nonce::assume_unique_for_key(nonce),
            Aad::empty(),
            &mut sealed,
        )
        .unwrap();
    serde_json::from_slice(plain.strip_suffix(&[2]).unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_is_notified_until_it_is_gone() {
    let dir = std::env::temp_dir().join(format!("orchd-push-test-{}", Uuid::new_v4()));
    let file = dir.join("push.json");
    let (service, url) = Service::serve().await;
    let push = Push::new(Some(file.clone()));
    assert!(push.call("orchd.snapshot", &json!({})).await.is_none());

    let key = push
        .call("orchd.push_key", &json!({}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        push.call("orchd.push_key", &json!({})).await.unwrap(),
        Ok(key.clone())
    );
    let mine = PrivateKey::generate(&ECDH_P256).unwrap();
    let auth = [9; 16];
    let on = json!({
        "endpoint": url, "p256dh": keys::base64url(mine.compute_public_key().unwrap().as_ref()),
        "auth": keys::base64url(&auth), "hello": true,
    });
    push.call("orchd.push_on", &on).await.unwrap().unwrap();
    let id = Uuid::from_u128(1);
    push.notify(json!({ "session": id, "title": "é" }), id)
        .await
        .unwrap();

    let got = std::mem::take(&mut *locked(&service.got));
    assert_eq!(
        open(&got[0].1, &mine, &auth)["title"],
        "Notifications are on"
    );
    assert_eq!(open(&got[1].1, &mine, &auth)["title"], "é");
    let header = |name: &str| got[1].0[name].to_str().unwrap().to_string();
    assert_eq!(header("topic"), id.simple().to_string());
    assert_eq!(header("content-encoding"), "aes128gcm");
    let proof = header("authorization");
    let (token, public) = proof
        .strip_prefix("vapid t=")
        .unwrap()
        .split_once(", k=")
        .unwrap();
    assert_eq!(public, key["key"]);
    let (said, signature) = token.rsplit_once('.').unwrap();
    aws_lc_rs::signature::UnparsedPublicKey::new(
        &aws_lc_rs::signature::ECDSA_P256_SHA256_FIXED,
        keys::from_base64url(public).unwrap(),
    )
    .verify(said.as_bytes(), &keys::from_base64url(signature).unwrap())
    .unwrap();
    let claims = keys::from_base64url(said.split_once('.').unwrap().1).unwrap();
    let claims: Value = serde_json::from_slice(&claims).unwrap();
    assert_eq!(claims["aud"], url.trim_end_matches("/to/1"));
    assert!(claims["sub"].as_str().unwrap().starts_with("https://"));

    service
        .gone
        .store(true, std::sync::atomic::Ordering::Relaxed);
    push.notify(json!({}), id).await.unwrap();
    push.notify(json!({}), id).await.unwrap();
    assert_eq!(service.count(), 1, "one that is gone is not asked again");
    push.forget().await.unwrap();
    assert!(!file.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn somebody_at_the_desktop_or_in_the_chat_is_not_notified() {
    let push = Push::new(None);
    assert!(!push.at_desk());
    push.desk(true);
    assert!(push.at_desk());
    push.desk(false);
    assert!(!push.at_desk());

    let session = Uuid::from_u128(1);
    push.read(&json!(session));
    std::thread::sleep(Duration::from_millis(2));
    let since = Instant::now();
    let due = Due {
        at: since,
        since,
        session,
        key: String::new(),
    };
    assert!(
        !push.was_read(&due),
        "read before it stopped is not read after"
    );
    std::thread::sleep(Duration::from_millis(2));
    push.read(&json!(session));
    assert!(push.was_read(&due));
}
