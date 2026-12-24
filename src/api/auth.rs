use axum::http::{HeaderMap, StatusCode, header::AUTHORIZATION};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Serialize;
use subtle::ConstantTimeEq;

use super::error::AppError;
use crate::{
    config::{Config, ForkConfig},
    oidc::{self, Claims},
    state::App,
};

fn eq(a: &str, b: &str) -> bool {
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

pub enum Stage<'a> {
    Fresh,
    InProgress(&'a str),
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Publisher {
    Token,
    Oidc(Box<Claims>),
}

impl Publisher {
    pub fn record(&self) -> String {
        serde_json::to_string(self).unwrap()
    }

    pub fn claims(&self) -> Option<&Claims> {
        match self {
            Self::Token => None,
            Self::Oidc(c) => Some(c.as_ref()),
        }
    }
}

fn fail(fork: &str, reason: &'static str, code: StatusCode, msg: String) -> AppError {
    tracing::warn!(fork, reason, msg, "publish auth failed");
    metrics::counter!("styx_publish_auth_failures_total", "fork" => fork.to_owned(), "reason" => reason)
        .increment(1);
    AppError::status(code, msg)
}

struct Bound {
    run_id: String,
    run_attempt: Option<String>,
    start_time: i64,
}

enum Started {
    Nothing,
    Token,
    Oidc(Bound),
}

async fn started(app: &App, fork: &str, version: &str) -> Result<Started, AppError> {
    let row: Option<(Option<String>, Option<String>, i64)> = sqlx::query_as(
        "SELECT p.oidc_run_id, p.oidc_run_attempt, p.start_time FROM publish_in_progress p \
         JOIN fork f ON f.id = p.fork_id WHERE f.name = ? AND p.version = ?",
    )
    .bind(fork)
    .bind(version)
    .fetch_optional(&app.db)
    .await?;
    Ok(match row {
        None => Started::Nothing,
        Some((None, _, _)) => Started::Token,
        Some((Some(run_id), run_attempt, start_time)) => Started::Oidc(Bound {
            run_id,
            run_attempt,
            start_time,
        }),
    })
}

pub async fn publisher<'a>(
    app: &'a App,
    fork: &str,
    headers: &HeaderMap,
    stage: Stage<'_>,
) -> Result<(&'a ForkConfig, Publisher), AppError> {
    let fc = app.cfg.fork(fork).ok_or_else(|| AppError::not_found(""))?;
    let unauth = |reason, msg: &str| fail(fork, reason, StatusCode::UNAUTHORIZED, msg.to_owned());
    let auth = headers
        .get(AUTHORIZATION)
        .ok_or_else(|| unauth("header", ""))?
        .to_str()
        .map_err(|_| unauth("header", "Need Bearer: auth type"))?;
    let token = auth
        .strip_prefix("Bearer ")
        .ok_or_else(|| unauth("header", "Need Bearer: auth type"))?;

    let static_ok = fc
        .update_token
        .as_deref()
        .is_some_and(|t| !t.is_empty() && eq(token, t));
    let Some(oidc_cfg) = &fc.github_oidc else {
        return match static_ok {
            true => Ok((fc, Publisher::Token)),
            false => Err(unauth("token", "Incorrect token")),
        };
    };
    let started = match stage {
        Stage::InProgress(version) => started(app, fork, version).await?,
        Stage::Fresh => Started::Nothing,
    };
    // a publish goes on with the kind of token that started it, so the
    // recorded publisher is the one that uploaded every file
    let bound = match (started, static_ok) {
        (Started::Oidc(_), true) => {
            return Err(unauth(
                "mixed",
                "Version was started with a GitHub OIDC token, the update token can't continue it",
            ));
        }
        (Started::Token, false) => {
            return Err(unauth(
                "mixed",
                "Version was started with the update token, only the update token can continue it",
            ));
        }
        (_, true) => return Ok((fc, Publisher::Token)),
        (Started::Oidc(b), false) => Some(b),
        (Started::Nothing, false) => None,
    };

    let timeout_ms = i64::try_from(app.cfg.publish.in_progress_timeout_minutes)
        .unwrap_or(i64::MAX)
        .saturating_mul(60_000);
    let allow_expired = bound
        .as_ref()
        .is_some_and(|b| crate::db::now_ms() - b.start_time < timeout_ms);
    let claims = oidc::verify(app, fork, oidc_cfg, token, allow_expired)
        .await
        .map_err(|e| match e {
            oidc::Error::Rejected { reason, msg } => {
                fail(fork, reason, StatusCode::UNAUTHORIZED, msg)
            }
            oidc::Error::Unavailable => fail(
                fork,
                "jwks",
                StatusCode::SERVICE_UNAVAILABLE,
                "OIDC: GitHub signing keys are unavailable".into(),
            ),
        })?;
    if let Some(b) = bound
        && (claims.run_id != b.run_id || Some(&claims.run_attempt) != b.run_attempt.as_ref())
    {
        return Err(fail(
            fork,
            "run",
            StatusCode::UNAUTHORIZED,
            format!(
                "OIDC: token is from run {} attempt {}, the version was started by run {} attempt {}",
                claims.run_id,
                claims.run_attempt,
                b.run_id,
                b.run_attempt.as_deref().unwrap_or("?"),
            ),
        ));
    }
    Ok((fc, Publisher::Oidc(Box::new(claims))))
}

pub fn check_version(
    fork: &str,
    fc: &ForkConfig,
    publisher: &Publisher,
    version: &str,
) -> Result<(), AppError> {
    let Some(c) = publisher.claims() else {
        return Ok(());
    };
    if fc
        .github_oidc
        .as_ref()
        .is_some_and(|o| o.require_version_is_sha)
        && c.sha.as_deref() != Some(version)
    {
        return Err(fail(
            fork,
            "version",
            StatusCode::FORBIDDEN,
            format!(
                "OIDC: version must equal the commit sha {}",
                c.sha.as_deref().unwrap_or("(none)")
            ),
        ));
    }
    Ok(())
}

pub fn basic<'a>(
    cfg: &'a Config,
    fork: &str,
    headers: &HeaderMap,
) -> Result<&'a ForkConfig, AppError> {
    let fc = cfg
        .fork(fork)
        .ok_or_else(|| AppError::not_found("Fork does not exist"))?;
    if !fc.private {
        return Ok(fc);
    }
    let fail = || AppError::Unauthorized {
        realm: Some(format!("fork_{fork}")),
        msg: "",
    };
    let raw = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
        .ok_or_else(fail)?;
    let decoded = STANDARD.decode(raw.trim()).map_err(|_| fail())?;
    let decoded = String::from_utf8(decoded).map_err(|_| fail())?;
    let (user, pass) = decoded.split_once(':').ok_or_else(fail)?;
    match fc.private_users.get(user) {
        Some(expected) if eq(pass, expected) => Ok(fc),
        _ => Err(fail()),
    }
}
