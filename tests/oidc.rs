mod common;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Json, Router,
    body::Body,
    http::{Request, StatusCode},
    response::IntoResponse,
    routing::get,
};
use common::*;
use jsonwebtoken::{Algorithm, EncodingKey, Header, jwk::Jwk};
use serde_json::{Value, json};
use styx::config::{Config, ForkOidcConfig};

const ISSUER: &str = "https://token.actions.test";
const KID: &str = "k1";

fn key() -> EncodingKey {
    EncodingKey::from_rsa_pem(include_bytes!("fixtures/oidc.pem")).unwrap()
}

#[derive(Clone)]
struct Keys {
    hits: Arc<AtomicUsize>,
    up: Arc<AtomicBool>,
    kids: Arc<Mutex<Vec<String>>>,
    delay_ms: Arc<AtomicU64>,
}

impl Keys {
    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
    fn down(&self) {
        self.up.store(false, Ordering::SeqCst);
    }
}

async fn key_server() -> (Keys, String) {
    let keys = Keys {
        hits: Default::default(),
        up: Arc::new(AtomicBool::new(true)),
        kids: Arc::new(Mutex::new(vec![KID.into()])),
        delay_ms: Default::default(),
    };
    let k = keys.clone();
    let app = Router::new().route(
        "/jwks",
        get(move || {
            let k = k.clone();
            async move {
                k.hits.fetch_add(1, Ordering::SeqCst);
                let delay = k.delay_ms.load(Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(delay)).await;
                if !k.up.load(Ordering::SeqCst) {
                    return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                }
                let jwks: Vec<Jwk> = k
                    .kids
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|kid| {
                        let mut j = Jwk::from_encoding_key(&key(), Algorithm::RS256).unwrap();
                        j.common.key_id = Some(kid.clone());
                        j
                    })
                    .collect();
                Json(json!({ "keys": jwks })).into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/jwks", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (keys, url)
}

fn oidc_cfg() -> ForkOidcConfig {
    toml::from_str(
        r#"
        repository_id = 74
        repository_owner_id = 9
        workflow = ".github/workflows/publish.yml"
        refs = ["refs/heads/master"]
        "#,
    )
    .unwrap()
}

async fn oidc_env_with(tweak: impl FnOnce(&mut Config)) -> (Env, Keys) {
    let (keys, url) = key_server().await;
    let e = env_with(|c| {
        c.github_oidc.issuer = ISSUER.into();
        c.github_oidc.jwks_url = url.parse().unwrap();
        for fork in ["public", "notoken"] {
            c.forks.get_mut(fork).unwrap().github_oidc = Some(oidc_cfg());
        }
        tweak(c);
    })
    .await;
    (e, keys)
}

async fn oidc_env() -> (Env, Keys) {
    oidc_env_with(|_| {}).await
}

fn now() -> u64 {
    jsonwebtoken::get_current_timestamp()
}

fn claims(fork: &str, run: &str) -> Value {
    let now = now();
    json!({
        "iss": ISSUER,
        "aud": format!("http://cdn.test/fork/{fork}"),
        "iat": now,
        "nbf": now,
        "exp": now + 300,
        "jti": "x",
        "repository": "space/station",
        "repository_id": "74",
        "repository_owner": "space",
        "repository_owner_id": "9",
        "ref": "refs/heads/master",
        "ref_type": "branch",
        "workflow": "Publish",
        "workflow_ref": "space/station/.github/workflows/publish.yml@refs/heads/master",
        "event_name": "push",
        "run_id": run,
        "run_number": "3",
        "run_attempt": "1",
        "sha": "abc",
        "actor": "someone",
    })
}

fn sign_with(claims: &Value, kid: &str) -> String {
    let mut h = Header::new(Algorithm::RS256);
    h.kid = Some(kid.into());
    jsonwebtoken::encode(&h, claims, &key()).unwrap()
}

fn sign(claims: &Value) -> String {
    sign_with(claims, KID)
}

fn expired(mut c: Value) -> Value {
    let now = now();
    c["iat"] = (now - 900).into();
    c["nbf"] = (now - 900).into();
    c["exp"] = (now - 600).into();
    c
}

fn with(mut c: Value, k: &str, v: impl Into<Value>) -> Value {
    c[k] = v.into();
    c
}

impl Env {
    async fn post_as(&self, token: &str, uri: &str, body: impl Into<Body>) -> Resp {
        self.send(
            Request::post(uri)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(body.into())
                .unwrap(),
        )
        .await
    }

    async fn start_as(&self, token: &str, fork: &str, version: &str) -> Resp {
        self.post_as(
            token,
            &format!("/fork/{fork}/publish/start"),
            format!(r#"{{"version":"{version}","engineVersion":"250.0.0"}}"#),
        )
        .await
    }

    async fn upload_as(&self, token: &str, fork: &str, version: &str, name: &str) -> Resp {
        let data = if name.contains("Client") {
            make_zip(&[("a.txt", b"a")])
        } else {
            make_zip(&[("Robust.Server", b"#!/bin/sh")])
        };
        self.send(
            Request::post(format!("/fork/{fork}/publish/file"))
                .header("authorization", format!("Bearer {token}"))
                .header("robust-cdn-publish-file", name)
                .header("robust-cdn-publish-version", version)
                .body(Body::from(data))
                .unwrap(),
        )
        .await
    }

    async fn finish_as(&self, token: &str, fork: &str, version: &str) -> Resp {
        self.post_as(
            token,
            &format!("/fork/{fork}/publish/finish"),
            format!(r#"{{"version":"{version}"}}"#),
        )
        .await
    }

    async fn publisher_of(&self, fork: &str, version: &str) -> Option<Value> {
        let s: Option<String> = sqlx::query_scalar(
            "SELECT fv.publisher FROM fork_version fv JOIN fork f ON f.id = fv.fork_id \
             WHERE f.name = ? AND fv.name = ?",
        )
        .bind(fork)
        .bind(version)
        .fetch_one(&self.app.db)
        .await
        .unwrap();
        s.map(|s| serde_json::from_str(&s).unwrap())
    }
}

fn ok(r: &Resp) {
    assert!(r.status.is_success(), "{} {}", r.status, r.text());
}

fn denied(r: &Resp, contains: &str) {
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text());
    assert!(
        r.text().contains(contains),
        "{:?} has no {contains:?}",
        r.text()
    );
}

#[tokio::test]
async fn a_publish_with_oidc_records_the_run() {
    let (e, keys) = oidc_env().await;
    let t = sign(&claims("notoken", "100"));
    ok(&e.start_as(&t, "notoken", "1.0.0").await);
    ok(&e.upload_as(&t, "notoken", "1.0.0", "SS14.Client.zip").await);
    ok(&e
        .upload_as(&t, "notoken", "1.0.0", "SS14.Server_linux-x64.zip")
        .await);
    ok(&e.finish_as(&t, "notoken", "1.0.0").await);
    assert_eq!(keys.hits(), 1);

    let p = e.publisher_of("notoken", "1.0.0").await.unwrap();
    assert_eq!(p["kind"], "oidc");
    assert_eq!(p["run_id"], "100");
    assert_eq!(p["sha"], "abc");
    assert_eq!(p["ref"], "refs/heads/master");

    styx::jobs::ingest_fork(&e.app, "notoken").await.unwrap();
    assert!(
        e.get("/fork/notoken/manifest")
            .await
            .text()
            .contains("1.0.0")
    );
}

#[tokio::test]
async fn a_publish_with_the_update_token_is_recorded_too() {
    let (e, _) = oidc_env().await;
    e.publish("public", "1.0.0", &[("a.txt", b"a")]).await;
    assert_eq!(
        e.publisher_of("public", "1.0.0").await.unwrap(),
        json!({ "kind": "token" })
    );
}

#[tokio::test]
async fn tokens_that_dont_match_the_fork_are_refused() {
    let (e, _) = oidc_env().await;
    let c = || claims("notoken", "1");
    let cases = [
        (sign(&claims("public", "1")), "audience"),
        (sign(&with(c(), "iss", "https://evil")), "issuer"),
        (sign(&with(c(), "repository_id", "75")), "repository_id"),
        (
            sign(&with(c(), "repository_owner_id", "10")),
            "repository_owner_id",
        ),
        (
            sign(&with(c(), "ref", "refs/heads/dev")),
            "ref refs/heads/dev",
        ),
        (sign(&with(c(), "ref_type", "tag")), "ref_type"),
        (
            sign(&with(
                c(),
                "workflow_ref",
                "space/station/.github/workflows/other.yml@refs/heads/master",
            )),
            "workflow_ref",
        ),
        (sign(&expired(c())), "expired"),
    ];
    for (t, why) in cases {
        denied(&e.start_as(&t, "notoken", "1.0.0").await, why);
    }
}

#[tokio::test]
async fn forged_tokens_are_refused() {
    let (e, _) = oidc_env().await;
    let good = sign(&claims("notoken", "1"));
    let (head, rest) = good.split_once('.').unwrap();
    let (payload, _) = rest.split_once('.').unwrap();

    let other = sign(&with(claims("notoken", "1"), "repository_id", "75"));
    let other_sig = other.rsplit_once('.').unwrap().1;
    denied(
        &e.start_as(&format!("{head}.{payload}.{other_sig}"), "notoken", "1.0.0")
            .await,
        "signature",
    );

    let b64 = |v: Value| {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string())
    };
    let none = format!("{}.{payload}.", b64(json!({ "alg": "none", "kid": KID })));
    denied(&e.start_as(&none, "notoken", "1.0.0").await, "");

    let mut h = Header::new(Algorithm::HS256);
    h.kid = Some(KID.into());
    let hs = jsonwebtoken::encode(
        &h,
        &claims("notoken", "1"),
        &EncodingKey::from_secret(b"secret").unwrap(),
    )
    .unwrap();
    denied(&e.start_as(&hs, "notoken", "1.0.0").await, "RS256");
}

#[tokio::test]
async fn environment_and_events_are_enforced() {
    let (e, _) = oidc_env_with(|c| {
        let o = c
            .forks
            .get_mut("notoken")
            .unwrap()
            .github_oidc
            .as_mut()
            .unwrap();
        o.environment = Some("publish".into());
        o.events = vec!["push".into(), "workflow_dispatch".into()];
    })
    .await;
    let c = || claims("notoken", "1");
    denied(
        &e.start_as(&sign(&c()), "notoken", "1").await,
        "environment",
    );
    denied(
        &e.start_as(&sign(&with(c(), "environment", "dev")), "notoken", "1")
            .await,
        "environment dev",
    );
    let c = || with(claims("notoken", "1"), "environment", "publish");
    denied(
        &e.start_as(
            &sign(&with(c(), "event_name", "pull_request_target")),
            "notoken",
            "1",
        )
        .await,
        "event_name",
    );
    ok(&e.start_as(&sign(&c()), "notoken", "1").await);
}

#[tokio::test]
async fn an_expired_token_finishes_its_own_run() {
    let (e, _) = oidc_env().await;
    ok(&e
        .start_as(&sign(&claims("notoken", "7")), "notoken", "1.0.0")
        .await);
    let old = sign(&expired(claims("notoken", "7")));
    ok(&e
        .upload_as(&old, "notoken", "1.0.0", "SS14.Client.zip")
        .await);
    ok(&e.finish_as(&old, "notoken", "1.0.0").await);
}

#[tokio::test]
async fn an_expired_token_stops_working_after_the_publish_timeout() {
    let (e, _) = oidc_env().await;
    ok(&e
        .start_as(&sign(&claims("notoken", "7")), "notoken", "1.0.0")
        .await);
    sqlx::query("UPDATE publish_in_progress SET start_time = start_time - 2 * 3600 * 1000")
        .execute(&e.app.db)
        .await
        .unwrap();
    let old = sign(&expired(claims("notoken", "7")));
    denied(
        &e.upload_as(&old, "notoken", "1.0.0", "SS14.Client.zip")
            .await,
        "expired",
    );
}

#[tokio::test]
async fn another_run_cant_add_to_a_started_version() {
    let (e, _) = oidc_env().await;
    ok(&e
        .start_as(&sign(&claims("notoken", "7")), "notoken", "1.0.0")
        .await);
    let other = sign(&claims("notoken", "8"));
    denied(
        &e.upload_as(&other, "notoken", "1.0.0", "SS14.Client.zip")
            .await,
        "run 8",
    );
    let retry = sign(&with(claims("notoken", "7"), "run_attempt", "2"));
    denied(&e.finish_as(&retry, "notoken", "1.0.0").await, "attempt 2");
}

#[tokio::test]
async fn the_update_token_cant_continue_an_oidc_publish() {
    let (e, _) = oidc_env().await;
    ok(&e
        .start_as(&sign(&claims("public", "7")), "public", "1.0.0")
        .await);
    denied(
        &e.upload_as(TOKEN, "public", "1.0.0", "SS14.Client.zip")
            .await,
        "OIDC",
    );
    denied(&e.finish_as(TOKEN, "public", "1.0.0").await, "OIDC");
}

#[tokio::test]
async fn a_token_publish_goes_on_with_the_token_only() {
    let (e, _) = oidc_env().await;
    ok(&e.start_as(TOKEN, "public", "1.0.0").await);
    let t = sign(&claims("public", "7"));
    denied(
        &e.upload_as(&t, "public", "1.0.0", "SS14.Client.zip").await,
        "only the update token",
    );
    denied(
        &e.finish_as(&t, "public", "1.0.0").await,
        "only the update token",
    );
    denied(
        &e.upload_as("wrong", "public", "1.0.0", "SS14.Client.zip")
            .await,
        "only the update token",
    );
    ok(&e
        .upload_as(TOKEN, "public", "1.0.0", "SS14.Client.zip")
        .await);
    ok(&e.finish_as(TOKEN, "public", "1.0.0").await);
    assert_eq!(
        e.publisher_of("public", "1.0.0").await.unwrap(),
        json!({ "kind": "token" })
    );
}

#[tokio::test]
async fn without_github_oidc_a_jwt_is_just_a_wrong_token() {
    let (e, keys) = oidc_env_with(|c| c.forks.get_mut("public").unwrap().github_oidc = None).await;
    denied(
        &e.start_as(&sign(&claims("public", "1")), "public", "1.0.0")
            .await,
        "Incorrect token",
    );
    denied(
        &e.start_as("wrong", "notoken", "1.0.0").await,
        "Incorrect token",
    );
    assert_eq!(keys.hits(), 0);
}

#[tokio::test]
async fn one_shot_and_control_update_take_oidc() {
    let (e, _) = oidc_env().await;
    let t = sign(&claims("notoken", "1"));
    let r = e.post_as(&t, "/fork/notoken/control/update", "").await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    let r = e
        .post_as(
            &t,
            "/fork/notoken/publish",
            r#"{"version":"1","engineVersion":"1","archive":""}"#,
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    let old = sign(&expired(claims("notoken", "1")));
    denied(
        &e.post_as(&old, "/fork/notoken/control/update", "").await,
        "expired",
    );
}

#[tokio::test]
async fn version_can_be_pinned_to_the_commit() {
    let (e, _) = oidc_env_with(|c| {
        let o = c
            .forks
            .get_mut("notoken")
            .unwrap()
            .github_oidc
            .as_mut()
            .unwrap();
        o.require_version_is_sha = true;
    })
    .await;
    let t = sign(&claims("notoken", "1"));
    let r = e.start_as(&t, "notoken", "1.0.0").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    let r = e
        .post_as(
            &t,
            "/fork/notoken/publish",
            r#"{"version":"1.0.0","engineVersion":"1","archive":"http://x/"}"#,
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    ok(&e.start_as(&t, "notoken", "abc").await);
}

#[tokio::test]
async fn unknown_keys_dont_refetch_within_a_minute() {
    let (e, keys) = oidc_env().await;
    let c = claims("notoken", "1");
    denied(
        &e.start_as(&sign_with(&c, "k2"), "notoken", "1").await,
        "unknown key k2",
    );
    assert_eq!(keys.hits(), 1);
    keys.kids.lock().unwrap().push("k3".into());
    denied(
        &e.start_as(&sign_with(&c, "k3"), "notoken", "2").await,
        "unknown key k3",
    );
    ok(&e.start_as(&sign(&c), "notoken", "3").await);
    assert_eq!(keys.hits(), 1);
}

#[tokio::test]
async fn cached_keys_outlive_the_key_server() {
    let (e, keys) = oidc_env().await;
    let c = claims("notoken", "1");
    ok(&e.start_as(&sign(&c), "notoken", "1").await);
    keys.down();
    ok(&e.start_as(&sign(&c), "notoken", "2").await);
    denied(
        &e.start_as(&sign_with(&c, "k2"), "notoken", "3").await,
        "unknown key",
    );
}

#[tokio::test]
async fn a_client_hanging_up_mid_fetch_doesnt_leave_the_cache_empty() {
    use tower::ServiceExt;
    let (e, keys) = oidc_env().await;
    keys.delay_ms.store(300, Ordering::SeqCst);
    let t = sign(&claims("notoken", "1"));
    let req = Request::post("/fork/notoken/publish/start")
        .header("authorization", format!("Bearer {t}"))
        .header("content-type", "application/json")
        .body(Body::from(r#"{"version":"1","engineVersion":"1"}"#))
        .unwrap();
    let router = e.router.clone();
    let hung_up = tokio::spawn(async move { router.oneshot(req).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    hung_up.abort();
    keys.delay_ms.store(0, Ordering::SeqCst);
    ok(&e.start_as(&t, "notoken", "2").await);
    assert_eq!(keys.hits(), 1);
}

#[tokio::test]
async fn no_keys_at_all_is_503() {
    let (e, keys) = oidc_env().await;
    keys.down();
    let r = e
        .start_as(&sign(&claims("notoken", "1")), "notoken", "1")
        .await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.text());
}

#[test]
fn github_oidc_config_is_validated() {
    let base = r#"
        base_url = "https://cdn.test/"
        [forks.a.github_oidc]
        repository_id = 1
        repository_owner_id = 2
    "#;
    let check = |extra: &str| {
        let cfg: Config = toml::from_str(&format!("{base}{extra}")).unwrap();
        cfg.validate().map_err(|e| e.to_string())
    };
    check("workflow = \".github/workflows/p.yml\"\nrefs = [\"refs/heads/master\"]").unwrap();
    assert!(check("workflow = \"p.yml\"\nrefs = [\"refs/heads/master\"]").is_err());
    assert!(check("workflow = \".github/workflows/p.yml\"\nrefs = []").is_err());
    assert!(check("workflow = \".github/workflows/p.yml\"\nrefs = [\"master\"]").is_err());
    assert!(check("workflow = \".github/workflows/p.yml\"\nrefs = [\"refs/tags/v1\"]").is_err());
    assert!(
        check("workflow = \".github/workflows/p.yml\"\nrefs = [\"refs/heads/m\"]\nevents = []")
            .is_err()
    );

    let mut cfg: Config = toml::from_str(&format!(
        "{base}workflow = \".github/workflows/p.yml\"\nrefs = [\"refs/heads/master\"]"
    ))
    .unwrap();
    cfg.github_oidc.jwks_url = "http://keys.example/jwks".parse().unwrap();
    assert!(cfg.validate().is_err());
    cfg.base_url = None;
    cfg.github_oidc.jwks_url = "https://keys.example/jwks".parse().unwrap();
    assert!(cfg.validate().is_err());
    cfg.forks
        .get_mut("a")
        .unwrap()
        .github_oidc
        .as_mut()
        .unwrap()
        .audience = Some("x".into());
    cfg.validate().unwrap();
    cfg.github_oidc.leeway_secs = 601;
    assert!(cfg.validate().is_err());
    cfg.github_oidc.leeway_secs = 60;
    cfg.github_oidc.issuer = String::new();
    assert!(cfg.validate().is_err());
}

#[tokio::test]
async fn garbage_tokens_are_refused_cleanly() {
    let (e, keys) = oidc_env().await;
    let b64 = |s: &str| {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s)
    };
    let rs = b64(r#"{"alg":"RS256","kid":"k1"}"#);
    let sig = sign(&claims("notoken", "1"));
    let sig = sig.rsplit_once('.').unwrap().1;
    let long_kid = b64(&format!(
        r#"{{"alg":"RS256","kid":"{}"}}"#,
        "k".repeat(10_000)
    ));
    let garbage = [
        "a.b.c".to_owned(),
        "...".into(),
        "a.b".into(),
        ".".into(),
        format!("{}.{}.{sig}", b64(r#"{"alg":"RS256"}"#), b64("{}")),
        format!("{rs}.!!!.{sig}"),
        format!("{rs}.{}.{sig}", b64("[]")),
        format!("{rs}.{}.", b64("{}")),
        format!("{long_kid}.{}.{sig}", b64("{}")),
    ];
    for g in &garbage {
        let r = e.start_as(g, "notoken", "1").await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{g:.80}: {}", r.text());
    }

    let c = || claims("notoken", "1");
    for (k, v) in [
        ("exp", json!("soon")),
        ("exp", json!(1.5)),
        ("exp", json!(1e30)),
        ("iat", json!(-1)),
        ("aud", json!(7)),
        ("repository_id", json!(true)),
        ("run_id", json!({ "a": 1 })),
        ("ref", Value::Null),
    ] {
        let r = e
            .start_as(&sign(&with(c(), k, v.clone())), "notoken", "1")
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{k}={v}: {}", r.text());
    }
    assert!(keys.hits() <= 2, "{}", keys.hits());
}
