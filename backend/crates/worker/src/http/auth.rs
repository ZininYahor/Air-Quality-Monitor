//! Who may call what (design: "Три секрета, три уровня доступа").
//!
//! - device: HTTP Basic auth; only the password is checked, against `INGEST_PASSWORD`
//!   (the firmware also sends a user name, which is ignored);
//! - read: `Authorization: Bearer` with `READ_TOKEN` or `ADMIN_TOKEN`;
//! - admin: `Authorization: Bearer` with `ADMIN_TOKEN`.
//!
//! Secrets are compared as SHA-256 digests in constant time, so neither the
//! content nor the length of a secret leaks through timing. A secret that is
//! missing or empty in the environment rejects every request, and an empty
//! credential is never accepted.
//!
//! The router calls [`require`] before any handler runs; handlers do not check
//! credentials themselves.

use base64::Engine as _;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use worker::{Env, Request};

use crate::error::ApiError;

pub const INGEST_PASSWORD: &str = "INGEST_PASSWORD";
pub const READ_TOKEN: &str = "READ_TOKEN";
pub const ADMIN_TOKEN: &str = "ADMIN_TOKEN";

/// Access level of a route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// No credentials (`GET /healthz`).
    Public,
    /// The sensor: Basic auth with `INGEST_PASSWORD`.
    Device,
    /// Widget and app: Bearer `READ_TOKEN` or `ADMIN_TOKEN`.
    Read,
    /// Management: Bearer `ADMIN_TOKEN`.
    Admin,
}

impl Access {
    /// Value of `WWW-Authenticate` in a 401 for this level.
    pub fn challenge(self) -> &'static str {
        match self {
            Access::Device => "Basic realm=\"aqm\"",
            _ => "Bearer",
        }
    }
}

/// Checks the request's `Authorization` header against the secrets in `env`.
/// `Err` is a ready 401.
#[inline(never)]
pub fn require(access: Access, req: &Request, env: &Env) -> Result<(), ApiError> {
    if access == Access::Public {
        return Ok(());
    }
    let header = req.headers().get("Authorization").ok().flatten();
    let secret = |name: &str| env.secret(name).ok().map(|s| s.to_string());
    if allows(access, header.as_deref(), secret) {
        Ok(())
    } else {
        Err(ApiError::unauthorized(access.challenge()))
    }
}

/// The decision itself, without `worker` types. `secret` returns the value of
/// a secret by name, or `None` if it is not set.
pub fn allows(
    access: Access,
    authorization: Option<&str>,
    secret: impl Fn(&str) -> Option<String>,
) -> bool {
    match access {
        Access::Public => true,
        Access::Device => match authorization.and_then(basic_password) {
            Some(password) => secret_matches(&password, secret(INGEST_PASSWORD).as_deref()),
            None => false,
        },
        Access::Read => match authorization.and_then(bearer_token) {
            Some(token) => {
                // Both comparisons always run, so timing does not tell which one matched.
                let read = secret_matches(token.as_bytes(), secret(READ_TOKEN).as_deref());
                let admin = secret_matches(token.as_bytes(), secret(ADMIN_TOKEN).as_deref());
                read | admin
            }
            None => false,
        },
        Access::Admin => match authorization.and_then(bearer_token) {
            Some(token) => secret_matches(token.as_bytes(), secret(ADMIN_TOKEN).as_deref()),
            None => false,
        },
    }
}

/// The password from `Basic base64(user:password)`; the user name is dropped.
/// `None` if the scheme is not Basic, the base64 is invalid, there is no `:`,
/// or the password is empty.
pub fn basic_password(authorization: &str) -> Option<Vec<u8>> {
    let encoded = credentials(authorization, "basic")?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let colon = decoded.iter().position(|&b| b == b':')?;
    let password = decoded[colon + 1..].to_vec();
    (!password.is_empty()).then_some(password)
}

/// The token from `Bearer <token>`; `None` if the scheme is not Bearer or the
/// token is empty.
pub fn bearer_token(authorization: &str) -> Option<&str> {
    credentials(authorization, "bearer")
}

/// The non-empty part after `<scheme> `, scheme compared case-insensitively.
fn credentials<'a>(authorization: &'a str, scheme: &str) -> Option<&'a str> {
    let authorization = authorization.trim();
    let (given_scheme, rest) = authorization.split_once([' ', '\t'])?;
    if !given_scheme.eq_ignore_ascii_case(scheme) {
        return None;
    }
    let rest = rest.trim();
    (!rest.is_empty()).then_some(rest)
}

/// `true` only if `expected` is set and non-empty, `given` is non-empty, and
/// both are equal. Compares SHA-256 digests in constant time.
pub fn secret_matches(given: &[u8], expected: Option<&str>) -> bool {
    let Some(expected) = expected.filter(|s| !s.is_empty()) else {
        return false;
    };
    if given.is_empty() {
        return false;
    }
    let given = Sha256::digest(given);
    let expected = Sha256::digest(expected.as_bytes());
    bool::from(given.as_slice().ct_eq(expected.as_slice()))
}
