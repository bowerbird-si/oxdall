use std::net::SocketAddr;

use axum::{
    Json, Router,
    extract::{ConnectInfo, Extension, Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::media::{
    self, Bucket,
    fetch::{FetchError, SafeUrlFetcher},
};

use super::{Web, WebResult, auth::Access};

pub(super) fn routes() -> Router<Web> {
    Router::new()
        .route("/assets/custom.css", get(custom_css))
        .route("/assets/custom.js", get(custom_js))
        .route("/assets/{name}", get(asset))
        .route("/build/{name}", get(asset))
        .route("/storage/{bucket}/{*path}", get(storage))
        .route("/app-icons/{appid}", get(catalog_icon))
        .route("/item-icons/{id}", get(item_icon))
        .route("/background/geometric.svg", get(geometric))
        .route("/items/websitelookup/{*url}", get(lookup))
}

async fn asset(Path(name): Path<String>) -> WebResult<Response> {
    let (mime, bytes) = match name.as_str() {
        "app.css" => (
            "text/css; charset=utf-8",
            include_bytes!("../../resources/assets/app.css").as_slice(),
        ),
        "app.js" => (
            "text/javascript; charset=utf-8",
            include_bytes!("../../resources/assets/app.js").as_slice(),
        ),
        "jquery.min.js" => (
            "text/javascript; charset=utf-8",
            include_bytes!("../../resources/assets/jquery.min.js").as_slice(),
        ),
        _ => return Err(StatusCode::NOT_FOUND),
    };
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response())
}

async fn custom_css(State(state): State<Web>, Extension(access): Extension<Access>) -> WebResult<Response> {
    custom_asset(&state, &access, "custom_css", "text/css; charset=utf-8").await
}

async fn custom_js(State(state): State<Web>, Extension(access): Extension<Access>) -> WebResult<Response> {
    custom_asset(&state, &access, "custom_js", "text/javascript; charset=utf-8").await
}

async fn custom_asset(state: &Web, access: &Access, key: &str, mime: &'static str) -> WebResult<Response> {
    let source = state
        .db
        .effective_key(key, access.profile)
        .await
        .map_err(super::internal)?
        .unwrap_or_default();
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                axum::http::HeaderName::from_static("cross-origin-resource-policy"),
                "same-origin",
            ),
        ],
        source,
    )
        .into_response())
}

fn image(mime: &'static str, bytes: Vec<u8>) -> Response {
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response()
}

async fn storage(
    State(state): State<Web>,
    Path((bucket, path)): Path<(String, String)>,
) -> WebResult<Response> {
    let bucket = Bucket::parse(&bucket).ok_or(StatusCode::NOT_FOUND)?;
    let dir = state.www();
    let (mime, bytes) = tokio::task::spawn_blocking(move || media::serve(&dir, bucket, &path))
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .map_err(|_| StatusCode::NOT_FOUND)?;
    Ok(image(mime, bytes))
}

pub(super) fn catalog_icon_url(state: &Web, id: &str) -> String {
    let id: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
    state.path(&format!("/app-icons/{}", id.replace('+', "%20")))
}

async fn item_icon(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
) -> WebResult<Response> {
    let item = state
        .db
        .item(id)
        .await
        .map_err(super::internal)?
        .filter(|item| access.sees(item))
        .ok_or(StatusCode::NOT_FOUND)?;
    if let Some(raw) = item.icon.as_deref() {
        let path = raw
            .strip_prefix("/storage/")
            .or_else(|| raw.strip_prefix("storage/"))
            .unwrap_or(raw);
        let path = path
            .strip_prefix("icons/")
            .or_else(|| path.strip_prefix("supportedapps/"))
            .unwrap_or(path);
        if let Some(local) = local_icon(&state, path).await {
            return Ok(local);
        }
    }
    if let Some(appid) = item.appid.as_deref()
        && let Ok(icon) = app_icon(&state, appid).await
    {
        return Ok(icon);
    }
    Ok(image(
        "image/svg+xml",
        crate::apps::catalog::monogram(&item.id.to_string(), &item.title),
    ))
}

async fn catalog_icon(State(state): State<Web>, Path(id): Path<String>) -> WebResult<Response> {
    app_icon(&state, &id).await
}

async fn local_icon(state: &Web, raw: &str) -> Option<Response> {
    let dir = state.www();
    let raw = raw.to_owned();
    let (mime, bytes) = tokio::task::spawn_blocking(move || media::serve(&dir, Bucket::Icons, &raw))
        .await
        .ok()?
        .ok()?;
    Some(image(mime, bytes))
}

async fn app_icon(state: &Web, id: &str) -> WebResult<Response> {
    if let Some(app) = state.apps.get(id) {
        for name in [app.icon.clone(), format!("{}/{}", app.class, app.icon)] {
            if let Some(local) = local_icon(state, &name).await {
                return Ok(local);
            }
        }
        if state.config.fetch_catalog_icons
            && let Some(remote) = upstream_icon(state, &app.class, &app.icon).await
        {
            return Ok(remote);
        }
        return Ok(image(
            "image/svg+xml",
            crate::apps::catalog::monogram(id, &app.name),
        ));
    }
    let app = state
        .db
        .application(id)
        .await
        .map_err(super::internal)?
        .ok_or(StatusCode::NOT_FOUND)?;
    if let Some(raw) = app.icon.as_deref() {
        let raw = raw
            .trim_start_matches("/storage/")
            .trim_start_matches("storage/")
            .trim_start_matches("icons/")
            .trim_start_matches("supportedapps/");
        if let Some(local) = local_icon(state, raw).await {
            return Ok(local);
        }
    }
    Ok(image(
        "image/svg+xml",
        crate::apps::catalog::monogram(id, &app.name),
    ))
}

async fn upstream_icon(state: &Web, class: &str, icon: &str) -> Option<Response> {
    let _permit = state.outbound.try_acquire().ok()?;
    let mut url = state.config.app_source.clone();
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .push(class)
        .push(icon);
    let bytes = SafeUrlFetcher {
        allow_internal: false,
    }
    .fetch(url.as_str(), media::MAX_IMAGE)
    .await
    .ok()?;
    let (mime, bytes) = media::remote_image(bytes).ok()?;
    Some(image(mime, bytes))
}

#[derive(Deserialize)]
struct Geometric {
    seed: Option<String>,
}

async fn geometric(Query(input): Query<Geometric>) -> WebResult<Response> {
    let seed = input.seed.as_deref().unwrap_or("heimdall");
    if seed.len() > 1024 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let config = media::GeometricBgConfig {
        enabled: true,
        seed: seed.to_owned(),
    };
    Ok(image(
        "image/svg+xml",
        config.render(1280, 800).unwrap_or_default().into_bytes(),
    ))
}

pub(super) async fn save(state: &Web, bucket: Bucket, bytes: Vec<u8>) -> WebResult<String> {
    let dir = state.www();
    tokio::task::spawn_blocking(move || media::save(&dir, bucket, bytes))
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .map_err(|err| match err {
            media::MediaError::Invalid => StatusCode::BAD_REQUEST,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        })
}

pub(super) async fn remote_icon(state: &Web, url: &str) -> WebResult<String> {
    let _permit = state
        .outbound
        .try_acquire()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let bytes = SafeUrlFetcher {
        allow_internal: state.config.allow_internal_requests,
    }
    .fetch(url, media::MAX_IMAGE)
    .await
    .map_err(fetch_status)?;
    save(state, Bucket::Icons, bytes).await
}

async fn lookup(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    Path(raw): Path<String>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> WebResult<Json<Value>> {
    if !state
        .limit
        .website_lookup(peer.map(|v| v.0.0.ip()), access.profile)
    {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    if raw.len() > 8192 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let bytes = STANDARD
        .decode(&raw)
        .or_else(|_| URL_SAFE.decode(&raw))
        .or_else(|_| URL_SAFE_NO_PAD.decode(&raw))
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let url = std::str::from_utf8(&bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
    let _permit = state
        .outbound
        .try_acquire()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let body = SafeUrlFetcher {
        allow_internal: state.config.allow_internal_requests,
    }
    .fetch(url, 512 * 1024)
    .await
    .map_err(fetch_status)?;
    // The browser receives metadata, never a remote HTML document under Oxdall's origin.
    let html = String::from_utf8_lossy(&body);
    let lower = html.to_ascii_lowercase();
    let title = lower
        .find("<title>")
        .and_then(|start| {
            let tail = &lower[start + 7..];
            let end = tail.find("</title>")?;
            html.get(start + 7..start + 7 + end)
        })
        .unwrap_or("")
        .trim()
        .chars()
        .take(255)
        .collect::<String>();
    Ok(Json(json!({"title":title})))
}

fn fetch_status(error: FetchError) -> StatusCode {
    match error {
        FetchError::Invalid => StatusCode::BAD_REQUEST,
        FetchError::Blocked => StatusCode::FORBIDDEN,
        FetchError::Remote => StatusCode::BAD_GATEWAY,
    }
}
