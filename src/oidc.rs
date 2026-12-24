use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use jsonwebtoken::{
    Algorithm, DecodingKey, Validation,
    errors::ErrorKind,
    jwk::{AlgorithmParameters, Jwk, PublicKeyUse},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;

use crate::{config::ForkOidcConfig, state::App};

const REFETCH_EVERY: Duration = Duration::from_secs(60);
const MAX_AGE: Duration = Duration::from_secs(24 * 3600);
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);

pub type JwksCache = Arc<tokio::sync::Mutex<Jwks>>;

#[derive(Default)]
pub struct Jwks {
    keys: HashMap<String, DecodingKey>,
    fetched: Option<Instant>,
    last_attempt: Option<Instant>,
}

impl Jwks {
    fn wants_fetch(&self, kid: &str, now: Instant) -> bool {
        let stale = self
            .fetched
            .is_none_or(|t| now.duration_since(t) >= MAX_AGE);
        let may = self
            .last_attempt
            .is_none_or(|t| now.duration_since(t) >= REFETCH_EVERY);
        (stale || !self.keys.contains_key(kid)) && may
    }
}

#[derive(Debug)]
pub enum Error {
    Rejected { reason: &'static str, msg: String },
    Unavailable,
}

fn reject(reason: &'static str, msg: impl Into<String>) -> Error {
    Error::Rejected {
        reason,
        msg: msg.into(),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Claims {
    pub repository: String,
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub workflow_ref: String,
    pub event_name: String,
    pub run_id: String,
    pub run_attempt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
}

pub fn audience(app: &App, fork: &str, cfg: &ForkOidcConfig) -> String {
    cfg.audience
        .clone()
        .unwrap_or_else(|| app.base_url(&format!("fork/{fork}")))
}

pub async fn verify(
    app: &App,
    fork: &str,
    cfg: &ForkOidcConfig,
    token: &str,
    allow_expired: bool,
) -> Result<Claims, Error> {
    let header =
        jsonwebtoken::decode_header(token).map_err(|_| reject("token", "Incorrect token"))?;
    if header.alg != Algorithm::RS256 {
        return Err(reject("alg", "OIDC: only RS256 tokens are accepted"));
    }
    let kid = header
        .kid
        .ok_or_else(|| reject("key", "OIDC: token has no kid"))?;
    if kid.len() > 128 {
        return Err(reject("key", "OIDC: unknown key"));
    }
    let key = key(app, &kid).await?;

    // the library only checks the signature, every claim is checked below
    let mut v = Validation::new(Algorithm::RS256);
    v.validate_exp = false;
    v.validate_nbf = false;
    v.validate_aud = false;
    v.required_spec_claims.clear();
    let data = jsonwebtoken::decode::<Map<String, Value>>(token, &key, &v).map_err(|e| match e
        .kind()
    {
        ErrorKind::InvalidSignature => reject("signature", "OIDC: bad signature"),
        ErrorKind::InvalidAlgorithm => reject("alg", "OIDC: only RS256 tokens are accepted"),
        _ => reject("token", "OIDC: malformed token"),
    })?;
    check(
        &data.claims,
        cfg,
        &app.cfg.github_oidc.issuer,
        &audience(app, fork, cfg),
        app.cfg.github_oidc.leeway_secs,
        allow_expired,
    )
}

fn text<'a>(c: &'a Map<String, Value>, k: &str) -> Result<&'a str, Error> {
    c.get(k)
        .and_then(Value::as_str)
        .ok_or_else(|| reject("claims", format!("OIDC: claim {k} is missing")))
}

fn id(c: &Map<String, Value>, k: &str) -> Result<String, Error> {
    match c.get(k) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(Value::Number(n)) => Ok(n.to_string()),
        _ => Err(reject("claims", format!("OIDC: claim {k} is missing"))),
    }
}

fn time(c: &Map<String, Value>, k: &str) -> Result<Option<u64>, Error> {
    match c.get(k) {
        None => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| reject("claims", format!("OIDC: claim {k} is not a timestamp"))),
    }
}

fn check(
    c: &Map<String, Value>,
    cfg: &ForkOidcConfig,
    issuer: &str,
    aud: &str,
    leeway: u64,
    allow_expired: bool,
) -> Result<Claims, Error> {
    let iss = text(c, "iss")?;
    if iss != issuer {
        return Err(reject("iss", format!("OIDC: issuer {iss} is not accepted")));
    }
    let aud_ok = match c.get("aud") {
        Some(Value::String(a)) => a == aud,
        Some(Value::Array(a)) => a.iter().any(|a| a.as_str() == Some(aud)),
        _ => false,
    };
    if !aud_ok {
        return Err(reject("aud", format!("OIDC: token audience is not {aud}")));
    }

    let now = jsonwebtoken::get_current_timestamp();
    let missing = |k| reject("claims", format!("OIDC: claim {k} is missing"));
    let exp = time(c, "exp")?.ok_or_else(|| missing("exp"))?;
    let iat = time(c, "iat")?.ok_or_else(|| missing("iat"))?;
    let late = now.saturating_add(leeway);
    if iat > late || time(c, "nbf")?.is_some_and(|nbf| nbf > late) {
        return Err(reject("nbf", "OIDC: token is not valid yet"));
    }
    if !allow_expired && exp.saturating_add(leeway) < now {
        return Err(reject("exp", "OIDC: token has expired"));
    }

    let repo_id = id(c, "repository_id")?;
    if repo_id != cfg.repository_id.to_string() {
        return Err(reject(
            "repository",
            format!("OIDC: repository_id {repo_id} is not allowed"),
        ));
    }
    let owner_id = id(c, "repository_owner_id")?;
    if owner_id != cfg.repository_owner_id.to_string() {
        return Err(reject(
            "repository",
            format!("OIDC: repository_owner_id {owner_id} is not allowed"),
        ));
    }

    let ref_type = text(c, "ref_type")?;
    if ref_type != "branch" {
        return Err(reject(
            "ref",
            format!("OIDC: ref_type {ref_type} is not allowed"),
        ));
    }
    let git_ref = text(c, "ref")?;
    if !cfg.refs.iter().any(|r| r == git_ref) {
        return Err(reject("ref", format!("OIDC: ref {git_ref} is not allowed")));
    }

    // pins the workflow file: anything else on the same branch
    // (pull_request_target, a new workflow) gets a token too
    let repository = text(c, "repository")?;
    let workflow_ref = text(c, "workflow_ref")?;
    if workflow_ref != format!("{repository}/{}@{git_ref}", cfg.workflow) {
        return Err(reject(
            "workflow",
            format!("OIDC: workflow_ref {workflow_ref} is not allowed"),
        ));
    }

    let environment = c.get("environment").and_then(Value::as_str);
    if let Some(want) = &cfg.environment
        && environment != Some(want.as_str())
    {
        return Err(reject(
            "environment",
            format!(
                "OIDC: environment {} is not allowed",
                environment.unwrap_or("(none)")
            ),
        ));
    }

    let event_name = text(c, "event_name")?;
    if !cfg.events.iter().any(|e| e == event_name) {
        return Err(reject(
            "event",
            format!("OIDC: event_name {event_name} is not allowed"),
        ));
    }

    Ok(Claims {
        repository: repository.to_owned(),
        git_ref: git_ref.to_owned(),
        workflow_ref: workflow_ref.to_owned(),
        event_name: event_name.to_owned(),
        run_id: id(c, "run_id")?,
        run_attempt: id(c, "run_attempt")?,
        sha: c.get("sha").and_then(Value::as_str).map(str::to_owned),
        actor: c.get("actor").and_then(Value::as_str).map(str::to_owned),
        environment: environment.map(str::to_owned),
    })
}

async fn key(app: &App, kid: &str) -> Result<DecodingKey, Error> {
    let mut c = app.jwks.clone().lock_owned().await;
    if c.wants_fetch(kid, Instant::now()) {
        let (http, url) = (app.http.clone(), app.cfg.github_oidc.jwks_url.clone());
        // in its own task: a client hanging up mid-fetch would otherwise
        // leave the cache without keys until the next attempt is allowed
        c = tokio::spawn(async move {
            match fetch(&http, url).await {
                Ok(keys) => {
                    c.keys = keys;
                    c.fetched = Some(Instant::now());
                }
                Err(e) => tracing::warn!(error = %e, "fetching the github oidc keys failed"),
            }
            c.last_attempt = Some(Instant::now());
            c
        })
        .await
        .map_err(|_| Error::Unavailable)?;
    }
    match c.keys.get(kid) {
        Some(k) => Ok(k.clone()),
        None if c.keys.is_empty() => Err(Error::Unavailable),
        None => Err(reject("key", format!("OIDC: unknown key {kid}"))),
    }
}

#[derive(Deserialize)]
struct KeySet {
    keys: Vec<Value>,
}

async fn fetch(http: &reqwest::Client, url: Url) -> anyhow::Result<HashMap<String, DecodingKey>> {
    let body = http
        .get(url)
        .timeout(FETCH_TIMEOUT)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    let set: KeySet = serde_json::from_slice(&body)?;
    let keys: HashMap<_, _> = set
        .keys
        .into_iter()
        .filter_map(|v| {
            let jwk: Jwk = serde_json::from_value(v).ok()?;
            if !matches!(jwk.algorithm, AlgorithmParameters::RSA(_))
                || jwk
                    .common
                    .public_key_use
                    .as_ref()
                    .is_some_and(|u| *u != PublicKeyUse::Signature)
            {
                return None;
            }
            let kid = jwk.common.key_id.clone()?;
            Some((kid, DecodingKey::from_jwk(&jwk).ok()?))
        })
        .collect();
    anyhow::ensure!(!keys.is_empty(), "no usable keys in the key set");
    tracing::debug!(keys = keys.len(), "fetched the github oidc keys");
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> ForkOidcConfig {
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

    fn claims() -> Map<String, Value> {
        let now = jsonwebtoken::get_current_timestamp();
        serde_json::json!({
            "iss": "https://issuer",
            "aud": "https://cdn/fork/x",
            "iat": now,
            "nbf": now,
            "exp": now + 300,
            "repository": "o/r",
            "repository_id": "74",
            "repository_owner_id": "9",
            "ref": "refs/heads/master",
            "ref_type": "branch",
            "workflow_ref": "o/r/.github/workflows/publish.yml@refs/heads/master",
            "event_name": "push",
            "run_id": "1",
            "run_attempt": "1",
            "sha": "abc",
        })
        .as_object()
        .unwrap()
        .clone()
    }

    fn reason(c: &Map<String, Value>, cfg: &ForkOidcConfig) -> &'static str {
        match check(c, cfg, "https://issuer", "https://cdn/fork/x", 60, false) {
            Ok(_) => "ok",
            Err(Error::Rejected { reason, .. }) => reason,
            Err(Error::Unavailable) => "unavailable",
        }
    }

    #[test]
    fn claims_are_checked() {
        let cfg = cfg();
        assert_eq!(reason(&claims(), &cfg), "ok");
        let bad: &[(&str, Value, &str)] = &[
            ("iss", "https://other".into(), "iss"),
            ("aud", "https://cdn/fork/y".into(), "aud"),
            ("aud", serde_json::json!(["a", "b"]), "aud"),
            ("exp", 1.into(), "exp"),
            ("nbf", (u64::MAX / 2).into(), "nbf"),
            ("repository_id", "75".into(), "repository"),
            ("repository_owner_id", "10".into(), "repository"),
            ("ref", "refs/heads/dev".into(), "ref"),
            ("ref_type", "tag".into(), "ref"),
            (
                "workflow_ref",
                "o/r/.github/workflows/other.yml@refs/heads/master".into(),
                "workflow",
            ),
            ("run_id", Value::Null, "claims"),
        ];
        for (k, v, want) in bad {
            let mut c = claims();
            c.insert(k.to_string(), v.clone());
            assert_eq!(reason(&c, &cfg), *want, "{k}");
        }
        let mut c = claims();
        c.insert("aud".into(), serde_json::json!(["a", "https://cdn/fork/x"]));
        assert_eq!(reason(&c, &cfg), "ok");
        c.insert("repository_id".into(), 74.into());
        assert_eq!(reason(&c, &cfg), "ok");
    }

    #[test]
    fn environment_and_events() {
        let mut cfg = cfg();
        cfg.environment = Some("publish".into());
        cfg.events = vec!["schedule".into()];
        let mut c = claims();
        assert_eq!(reason(&c, &cfg), "environment");
        c.insert("environment".into(), "staging".into());
        assert_eq!(reason(&c, &cfg), "environment");
        c.insert("environment".into(), "publish".into());
        assert_eq!(reason(&c, &cfg), "event");
        c.insert("event_name".into(), "schedule".into());
        assert_eq!(reason(&c, &cfg), "ok");
    }

    #[test]
    fn keys_are_refetched_for_new_kids_and_daily() {
        let t = Instant::now();
        let mut j = Jwks::default();
        assert!(j.wants_fetch("k1", t));
        j.keys
            .insert("k1".into(), DecodingKey::from_secret(b"x").unwrap());
        j.fetched = Some(t);
        j.last_attempt = Some(t);
        assert!(!j.wants_fetch("k1", t));
        assert!(!j.wants_fetch("k2", t + Duration::from_secs(59)));
        assert!(j.wants_fetch("k2", t + Duration::from_secs(60)));
        assert!(!j.wants_fetch("k1", t + Duration::from_secs(3600)));
        assert!(j.wants_fetch("k1", t + MAX_AGE));
    }

    #[test]
    fn only_safe_events_by_default() {
        let cfg = cfg();
        for (ev, want) in [
            ("push", "ok"),
            ("workflow_dispatch", "ok"),
            ("schedule", "ok"),
            ("pull_request_target", "event"),
            ("workflow_run", "event"),
            ("issue_comment", "event"),
        ] {
            let mut c = claims();
            c.insert("event_name".into(), ev.into());
            assert_eq!(reason(&c, &cfg), want, "{ev}");
        }
    }

    #[test]
    fn expired_tokens_only_when_allowed() {
        let mut c = claims();
        c.insert("exp".into(), 1.into());
        assert!(check(&c, &cfg(), "https://issuer", "https://cdn/fork/x", 60, true).is_ok());
    }
}
