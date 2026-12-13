//! Serves the embedded web UI (see `build.rs`).
//!
//! The UI is a single-page app: any GET outside the API prefixes that does
//! not name a file gets `index.html`, and the client-side router takes over.
//! Files under `assets/` carry a content hash in their name and are cached
//! forever; everything else is revalidated on each load so a new build is
//! picked up immediately.

use axum::http::{HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use crate::routes::api_not_found;

include!(concat!(env!("OUT_DIR"), "/ui_assets.rs"));

/// Only scripts from the gateway itself may run, so injected markup cannot
/// load or inline code. Inline styles stay allowed: the theme switcher adds
/// a `<style>` element, and they cannot run code. `frame-ancestors` stops
/// other sites framing the console (clickjacking).
const CSP: &str = "default-src 'self'; script-src 'self'; \
    style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; \
    object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// Path prefixes that belong to the gateway itself, never to the UI.
const RESERVED: &[&str] = &["/api/", "/v1/", "/v1beta/", "/metrics"];

/// Fallback handler: serves a UI file, `index.html` for client-side routes,
/// or a JSON 404 for unknown API paths.
pub(crate) async fn serve(method: Method, uri: Uri) -> Response {
    let path = uri.path();
    let reserved = RESERVED
        .iter()
        .any(|p| path.starts_with(p) || path == p.trim_end_matches('/'));
    if reserved || !(method == Method::GET || method == Method::HEAD) {
        return api_not_found(path);
    }
    let name = match path.trim_start_matches('/') {
        "" => "index.html",
        n => n,
    };
    if let Some(body) = find(name) {
        return file(name, body);
    }
    // A missing hashed asset is a stale page asking for an old build, not a
    // client-side route: answering with HTML would only fail to parse.
    if name.starts_with("assets/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    match find("index.html") {
        Some(body) => file("index.html", body),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn find(name: &str) -> Option<&'static [u8]> {
    ASSETS
        .binary_search_by(|(n, _)| (*n).cmp(name))
        .ok()
        .map(|i| ASSETS[i].1)
}

fn file(name: &str, body: &'static [u8]) -> Response {
    let cache = if UI_BUILT && name.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mut res = body.into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime(name)));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    res
}

fn mime(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
    match ext {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assets_are_sorted_for_binary_search() {
        assert!(ASSETS.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(
            find("index.html").is_some(),
            "index.html is always embedded"
        );
    }

    #[test]
    fn mime_by_extension() {
        assert_eq!(
            mime("assets/index-abc.js"),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(mime("index.html"), "text/html; charset=utf-8");
        assert_eq!(mime("LICENSE"), "application/octet-stream");
    }
}
