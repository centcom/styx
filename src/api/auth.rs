use axum::http::{HeaderMap, header::AUTHORIZATION};
use base64::{Engine, engine::general_purpose::STANDARD};
use subtle::ConstantTimeEq;

use super::error::AppError;
use crate::config::{Config, ForkConfig};

fn eq(a: &str, b: &str) -> bool {
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

pub fn bearer<'a>(
    cfg: &'a Config,
    fork: &str,
    headers: &HeaderMap,
) -> Result<&'a ForkConfig, AppError> {
    let fc = cfg.fork(fork).ok_or_else(|| AppError::not_found(""))?;
    let unauth = |msg| AppError::Unauthorized { realm: None, msg };
    let auth = headers
        .get(AUTHORIZATION)
        .ok_or_else(|| unauth(""))?
        .to_str()
        .map_err(|_| unauth("Need Bearer: auth type"))?;
    let token = auth
        .strip_prefix("Bearer ")
        .ok_or_else(|| unauth("Need Bearer: auth type"))?;
    match &fc.update_token {
        Some(expected) if !expected.is_empty() && eq(token, expected) => Ok(fc),
        _ => Err(unauth("Incorrect token")),
    }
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
