use crate::state::AppState;
use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use rust_embed::RustEmbed;

/// Frontend build artifacts embedded directly into the single Rust executable.
#[derive(RustEmbed)]
#[folder = "../../frontend/dist"]
struct FrontendAssets;

const DEFAULT_AVATAR_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128">
  <defs>
    <linearGradient id="g" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#ff66aa"/>
      <stop offset="100%" stop-color="#6b4cff"/>
    </linearGradient>
  </defs>
  <rect width="128" height="128" rx="24" fill="url(#g)"/>
  <circle cx="64" cy="48" r="22" fill="#fff" fill-opacity="0.92"/>
  <path d="M26 110c6-22 22-32 38-32s32 10 38 32" fill="#fff" fill-opacity="0.92"/>
</svg>"##;

/// Serves static files from `frontend/dist` with SPA fallback to `index.html`,
/// or serves avatar images when accessed via an `a.*` avatar subdomain.
pub async fn serve_spa(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if host.starts_with("a.") {
        let id = uri.path().trim_start_matches('/').to_string();
        return serve_avatar(State(state), Path(id)).await;
    }

    let raw_path = uri.path().trim_start_matches('/');
    let path = if raw_path.is_empty() {
        "index.html"
    } else {
        raw_path
    };

    if let Some(response) = embedded_file_response(path) {
        return response;
    }

    // SPA client-side route fallback.
    if !path.contains('.') {
        if let Some(response) = embedded_file_response("index.html") {
            return response;
        }
    }

    (StatusCode::NOT_FOUND, "Not Found").into_response()
}

pub fn avatar_format(data: &[u8]) -> Option<image::ImageFormat> {
    use image::ImageFormat::{Jpeg, Png, WebP};
    image::guess_format(data)
        .ok()
        .filter(|f| matches!(f, Png | Jpeg | WebP))
}

pub fn avatar_path(state: &AppState, id: i64) -> std::path::PathBuf {
    std::path::Path::new(&state.config.data_dir)
        .join("avatars")
        .join(id.to_string())
}

pub fn banner_path(state: &AppState, id: i64) -> std::path::PathBuf {
    std::path::Path::new(&state.config.data_dir)
        .join("banners")
        .join(id.to_string())
}

/// Serves a custom profile banner. Unlike avatars there is no default
/// image: a missing banner is a plain 404 (the profile API's `has_banner`
/// flag lets the frontend avoid requesting one that does not exist).
pub async fn serve_banner(State(state): State<AppState>, Path(raw): Path<String>) -> Response {
    let Ok(id) = raw.parse::<i64>() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if id <= 0 {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let mut res = match tokio::fs::read(banner_path(&state, id)).await {
        Ok(data) => match avatar_format(&data) {
            Some(fmt) => ([(header::CONTENT_TYPE, fmt.to_mime_type())], data).into_response(),
            None => return StatusCode::NOT_FOUND.into_response(),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return StatusCode::NOT_FOUND.into_response();
        }
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    res.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=60, must-revalidate"),
    );
    res
}

pub async fn serve_avatar(State(state): State<AppState>, Path(raw): Path<String>) -> Response {
    let Ok(id) = raw.parse::<i64>() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if id <= 0 {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let mut res = match tokio::fs::read(avatar_path(&state, id)).await {
        Ok(data) => match avatar_format(&data) {
            Some(fmt) => ([(header::CONTENT_TYPE, fmt.to_mime_type())], data).into_response(),
            None => return StatusCode::NOT_FOUND.into_response(),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (
            [(header::CONTENT_TYPE, "image/svg+xml")],
            DEFAULT_AVATAR_SVG,
        )
            .into_response(),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    res.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=60, must-revalidate"),
    );
    res
}

fn embedded_file_response(path: &str) -> Option<Response> {
    let asset = FrontendAssets::get(path)?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let mut res = (StatusCode::OK, asset.data.into_owned()).into_response();
    if let Ok(val) = HeaderValue::from_str(mime.as_ref()) {
        res.headers_mut().insert(header::CONTENT_TYPE, val);
    }
    Some(res)
}
