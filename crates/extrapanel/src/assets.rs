//! The web UI is compiled into the binary (`web/dist`). Debug builds read it
//! from disk so a rebuilt UI shows up without recompiling the panel.

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../web/dist"]
struct Dist;

pub async fn serve(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path == "api" || path.starts_with("api/") {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }

    let path = if path.is_empty() { "index.html" } else { path };
    if let Some(file) = Dist::get(path) {
        // files under assets/ have content hashes in their names
        let cache = if path.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
        return respond(file.metadata.mimetype(), cache, file.data.into_owned());
    }

    // Unknown path without an extension: a client-side route, hand it to the SPA.
    let looks_like_file = path.rsplit('/').next().is_some_and(|last| last.contains('.'));
    if !looks_like_file {
        if let Some(index) = Dist::get("index.html") {
            return respond("text/html", "no-cache", index.data.into_owned());
        }
    }
    (StatusCode::NOT_FOUND, "not found").into_response()
}

fn respond(mime: &str, cache: &'static str, body: Vec<u8>) -> Response {
    let mut res = Response::new(Body::from(body));
    let headers = res.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(mime).unwrap_or(HeaderValue::from_static("application/octet-stream")));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    res
}
