//! Login cookies and the same-origin check for requests that change
//! state.

use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::error::AdminError;
use super::session;
use crate::state::AppState;

pub(super) fn is_safe(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

/// Rejects a browser request sent from another site. Browsers attach
/// `Origin` to every cross-origin request and to same-origin ones that
/// change state; a missing header means a non-browser client, which has no
/// ambient cookies to abuse.
pub(super) fn same_origin(headers: &HeaderMap) -> Result<(), AdminError> {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return Ok(());
    };
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok());
    let origin_host = origin
        .to_str()
        .ok()
        .and_then(|o| o.split_once("://"))
        .map(|(_, rest)| rest);
    match (origin_host, host) {
        (Some(o), Some(h)) if o.eq_ignore_ascii_case(h) => Ok(()),
        _ => Err(AdminError::Forbidden(
            "cross-origin request rejected".to_owned(),
        )),
    }
}

/// The value of cookie `name` in the request, if present.
pub(super) fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| {
            let (n, value) = pair.trim().split_once('=')?;
            (n == name && !value.is_empty()).then_some(value)
        })
}

/// A `Set-Cookie` value. A zero `max_age` with an empty value clears it.
pub(super) fn set_cookie(
    name: &str,
    value: &str,
    path: &str,
    max_age: Duration,
    secure: bool,
) -> HeaderValue {
    // `Secure` is set only when the gateway is reached over HTTPS, so
    // plain-HTTP deployments on a LAN still work.
    let v = format!(
        "{name}={value}; Path={path}; HttpOnly; SameSite=Strict; Max-Age={}{}",
        max_age.as_secs(),
        if secure { "; Secure" } else { "" },
    );
    // Values are base64url and JWTs, always valid header bytes.
    HeaderValue::from_str(&v).unwrap_or_else(|_| HeaderValue::from_static(""))
}

/// Whether the client reached us over HTTPS. The gateway itself speaks
/// plain HTTP, so TLS means a reverse proxy that says so in
/// `X-Forwarded-Proto`.
pub(super) fn is_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("https"))
}

/// 204 carrying both cookies for a login `family`.
pub(super) fn with_tokens(
    st: &AppState,
    headers: &HeaderMap,
    family: &str,
    identity: Option<i64>,
    refresh_token: &str,
) -> Result<Response, AdminError> {
    let access = st
        .access_tokens
        .issue(family, identity)
        .map_err(AdminError::internal)?;
    let secure = is_https(headers);
    let mut res = StatusCode::NO_CONTENT.into_response();
    let h = res.headers_mut();
    h.append(
        header::SET_COOKIE,
        set_cookie(
            session::ACCESS_COOKIE,
            &access,
            session::ACCESS_PATH,
            session::ACCESS_TTL,
            secure,
        ),
    );
    h.append(
        header::SET_COOKIE,
        set_cookie(
            session::REFRESH_COOKIE,
            refresh_token,
            session::REFRESH_PATH,
            session::REFRESH_IDLE,
            secure,
        ),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

/// Response that clears both cookies, wrapped around `res`.
pub(super) fn clearing_tokens(mut res: Response, headers: &HeaderMap) -> Response {
    let secure = is_https(headers);
    let h = res.headers_mut();
    for (name, path) in [
        (session::ACCESS_COOKIE, session::ACCESS_PATH),
        (session::REFRESH_COOKIE, session::REFRESH_PATH),
    ] {
        h.append(
            header::SET_COOKIE,
            set_cookie(name, "", path, Duration::ZERO, secure),
        );
    }
    res
}
