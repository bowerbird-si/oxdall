//! Axum routes for the Heimdall tile editor, live stats, and Oxdall health.

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use oxblade::{engine::Environment, loader::MemoryLoader, translate::Translator};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::{
    Result,
    apps::{self, Credentials, QBITTORRENT},
    config::Config,
    data::{Item, OxdallDb},
    i18n::Catalog,
    nginx_gate::{self, NginxAccessPolicy},
};

#[derive(Clone)]
struct Web {
    config: Arc<Config>,
    db: OxdallDb,
    catalog: Catalog,
    views: Arc<Environment<MemoryLoader>>,
    policy: NginxAccessPolicy,
    passwords: Arc<Semaphore>,
    outbound: Arc<Semaphore>,
}

/// Constructs the router after checking the nginx cutover policy.
///
/// The caller must wait for success before binding a listener. M0 recognizes a
/// password-bearing Heimdall profile via HTTP Basic, not a PHP session cookie.
/// When a migrated nginx Basic gate is also active, the same request must
/// satisfy both the nginx gate and the profile password for editor access.
///
/// ```no_run
/// # async fn example() -> oxdall::Result<()> {
/// let config = oxdall::config::Config::load("/config")?;
/// let db = oxdall::data::OxdallDb::connect(&config.database).await?;
/// let router = oxdall::web::router(config, db)?;
/// # Ok(()) }
/// ```
pub fn router(config: Config, db: OxdallDb) -> Result<Router> {
    let policy = nginx_gate::inspect(&config.config_dir, config.allow_unmanaged_nginx)?;
    let catalog = Catalog::embedded()?;
    let views = Environment::builder(
        MemoryLoader::new()
            .view("config", include_str!("qbittorrent-config.blade.html"))
            .view("stats", include_str!("qbittorrent-stats.blade.html")),
    )
    .translator(catalog.clone())
    .build();
    let state = Web {
        config: Arc::new(config),
        db,
        catalog,
        views: Arc::new(views),
        policy,
        passwords: Arc::new(Semaphore::new(4)),
        outbound: Arc::new(Semaphore::new(16)),
    };
    Ok(Router::new()
        .route("/health", get(health))
        .route("/appload", post(appload))
        .route("/view/{name_view}", get(view))
        .route("/test_config", post(test_config))
        .route("/get_stats/{id}", get(stats))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(middleware::from_fn_with_state(state.clone(), nginx_auth))
        .with_state(state))
}

fn basic(headers: &HeaderMap) -> Option<(String, Vec<u8>)> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, payload) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("Basic") || payload.len() > 2048 {
        return None;
    }
    let bytes = STANDARD.decode(payload).ok()?;
    let (username, password) = bytes.split_at(bytes.iter().position(|byte| *byte == b':')?);
    let username = std::str::from_utf8(username).ok()?;
    if username.is_empty() || username.len() > 255 {
        return None;
    }
    Some((username.to_owned(), password.get(1..)?.to_vec()))
}

async fn nginx_auth(State(state): State<Web>, request: Request, next: Next) -> Response {
    if let NginxAccessPolicy::BasicAuth(store) = state.policy {
        let Some((username, password)) = basic(request.headers()) else {
            return challenge();
        };
        let Ok(permit) = state.passwords.try_acquire_owned() else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let valid = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.verify(&username, &password)
        })
        .await
        .unwrap_or(false);
        if !valid {
            return challenge();
        }
    }
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn challenge() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [
            (
                header::WWW_AUTHENTICATE,
                "Basic realm=\"Oxdall\", charset=\"UTF-8\"",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
    )
        .into_response()
}

async fn actor(state: &Web, headers: &HeaderMap) -> WebResult<Option<i64>> {
    let Some((username, password)) = basic(headers) else {
        return Ok(None);
    };
    let Some(user) = state.db.user_by_name(&username).await.map_err(internal)? else {
        return Ok(None);
    };
    let Some(hash) = user.password else {
        return Ok(None);
    };
    let permit = state
        .passwords
        .clone()
        .try_acquire_owned()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let valid = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        nginx_gate::verify_bcrypt(&password, &hash)
    })
    .await
    .unwrap_or(false);
    Ok(valid.then_some(user.id))
}

fn has_roles(item: &Item) -> bool {
    item.role
        .as_deref()
        .is_some_and(|role| !matches!(role.trim(), "" | "[]" | "null"))
}

fn can_edit(actor: i64, item: &Item) -> bool {
    !has_roles(item) && (actor == item.user_id || (actor == 1 && item.user_id == 0))
}

type WebResult<T> = std::result::Result<T, StatusCode>;

fn internal(_: crate::OxdallError) -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

async fn health(State(state): State<Web>) -> WebResult<Json<Value>> {
    let (items, users) = state.db.health_counts().await.map_err(internal)?;
    Ok(Json(json!({"status":"ok", "items":items, "users":users})))
}

#[derive(Deserialize)]
struct AppLoad {
    #[serde(alias = "appid")]
    app: String,
    #[serde(default)]
    item_id: Option<Id>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Id {
    Number(i64),
    String(String),
}

impl Id {
    fn value(self) -> WebResult<i64> {
        match self {
            Self::Number(id) => Ok(id),
            Self::String(id) => id.parse().map_err(|_| StatusCode::BAD_REQUEST),
        }
    }
}

async fn appload(State(state): State<Web>, headers: HeaderMap, body: Bytes) -> WebResult<Json<Value>> {
    let req: AppLoad = payload(&state, &headers, &body)?;
    let mut app = if let Some(app) = state.db.application(&req.app).await.map_err(internal)? {
        serde_json::to_value(app).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    } else if req.app == QBITTORRENT {
        serde_json::from_str(include_str!("qbittorrent.json"))
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    } else {
        return Err(StatusCode::NOT_FOUND);
    };
    let colour = if app["tile_background"] == "light" {
        "#fafbfc"
    } else {
        "#161b1f"
    };
    app["colour"] = json!(colour);
    if req.app == QBITTORRENT {
        app["custom"] = json!("qBittorrent.config");
        if let Some(id) = req.item_id
            && let Some(actor) = actor(&state, &headers).await?
            && let Some(item) = state.db.item(id.value()?).await.map_err(internal)?
            && item.kind == 0
            && item.appid.as_deref() == Some(QBITTORRENT)
            && can_edit(actor, &item)
        {
            app["appvalue"] = json!(item.description);
        }
    }
    Ok(Json(app))
}

async fn view(
    State(state): State<Web>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> WebResult<Html<String>> {
    if !matches!(name.as_str(), "qBittorrent" | "qBittorrent.config") {
        return Err(StatusCode::NOT_FOUND);
    }
    let catalog = state.catalog.for_request(
        headers
            .get(header::ACCEPT_LANGUAGE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or(""),
    );
    let line = |key| catalog.get(key, &[], None);
    let rendered = state
        .views
        .render_json(
            "config",
            &json!({
                "appid": QBITTORRENT,
                "override": line("app.apps.override"),
                "username": line("app.apps.username"),
                "password": line("app.apps.password"),
                "test": "Test configuration",
            }),
        )
        .map_err(|err| {
            eprintln!("could not render the qBittorrent configuration fragment: {err}");
            StatusCode::INTERNAL_SERVER_ERROR
        })?;
    Ok(Html(rendered))
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TestRequest {
    Nested { data: TestInput },
    Flat(TestInput),
}

#[derive(Deserialize)]
struct TestInput {
    #[serde(alias = "type", alias = "app")]
    appid: String,
    #[serde(default, alias = "id")]
    item_id: Option<Id>,
    url: String,
    username: Option<String>,
    password: Option<String>,
}

async fn test_config(State(state): State<Web>, headers: HeaderMap, body: Bytes) -> WebResult<Json<Value>> {
    let Some(actor) = actor(&state, &headers).await? else {
        return Err(StatusCode::FORBIDDEN);
    };
    let input = match payload(&state, &headers, &body)? {
        TestRequest::Nested { data } | TestRequest::Flat(data) => data,
    };
    if input.appid != QBITTORRENT {
        return Err(StatusCode::NOT_FOUND);
    }
    let url = apps::destination(&input.url).ok_or(StatusCode::BAD_REQUEST)?;
    let item = match input.item_id {
        Some(id) => {
            let item = state
                .db
                .item(id.value()?)
                .await
                .map_err(internal)?
                .ok_or(StatusCode::FORBIDDEN)?;
            if item.kind != 0
                || !can_edit(actor, &item)
                || item.appid.as_deref() != Some(input.appid.as_str())
            {
                return Err(StatusCode::FORBIDDEN);
            }
            Some(item)
        }
        None => None,
    };
    let credentials = match input.password.filter(|value| !value.is_empty()) {
        Some(password) => Credentials {
            password,
            username: input.username.ok_or(StatusCode::BAD_REQUEST)?,
            override_url: None,
        },
        None => {
            let (saved, stored_url) = item
                .as_ref()
                .and_then(Credentials::saved)
                .ok_or(StatusCode::FORBIDDEN)?;
            if url.origin() != stored_url.origin()
                || input
                    .username
                    .as_deref()
                    .is_some_and(|username| username != saved.username)
            {
                return Err(StatusCode::FORBIDDEN);
            }
            saved
        }
    };
    let _permit = state
        .outbound
        .try_acquire()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    match apps::version(url, credentials, state.config.allow_internal_requests).await {
        Ok(()) => Ok(Json(json!({"status": "ok"}))),
        Err(apps::ConnectorError::Destination) => Err(StatusCode::FORBIDDEN),
        Err(_) => Err(StatusCode::BAD_GATEWAY),
    }
}

// JavaScript's legacy form encoding nests the connector input in data[...].
fn payload<T: serde::de::DeserializeOwned>(state: &Web, headers: &HeaderMap, body: &[u8]) -> WebResult<T> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim)
        .unwrap_or("");
    let origin = headers.get(header::ORIGIN);
    if origin.is_some_and(|value| {
        value.as_bytes() != state.config.app_url.origin().ascii_serialization().as_bytes()
    }) || headers
        .get("sec-fetch-site")
        .is_some_and(|value| value != "same-origin" && value != "none")
    {
        return Err(StatusCode::FORBIDDEN);
    }
    match content_type {
        "application/json" => serde_json::from_slice(body).map_err(|_| StatusCode::BAD_REQUEST),
        "application/x-www-form-urlencoded" if origin.is_some() => {
            let mut fields = BTreeMap::new();
            let mut data = BTreeMap::new();
            for (key, value) in url::form_urlencoded::parse(body) {
                if key == "item_id" && value.is_empty() {
                    continue;
                }
                let previous =
                    if let Some(key) = key.strip_prefix("data[").and_then(|key| key.strip_suffix(']')) {
                        if key == "id" && value.is_empty() {
                            continue;
                        }
                        data.insert(key.to_owned(), json!(value))
                    } else {
                        fields.insert(key.into_owned(), json!(value))
                    };
                if previous.is_some() {
                    return Err(StatusCode::BAD_REQUEST);
                }
            }
            if !data.is_empty() && fields.insert("data".into(), json!(data)).is_some() {
                return Err(StatusCode::BAD_REQUEST);
            }
            serde_json::from_value(json!(fields)).map_err(|_| StatusCode::BAD_REQUEST)
        }
        "application/x-www-form-urlencoded" => Err(StatusCode::FORBIDDEN),
        _ => Err(StatusCode::UNSUPPORTED_MEDIA_TYPE),
    }
}

async fn stats(State(state): State<Web>, Path(id): Path<i64>, headers: HeaderMap) -> Json<Value> {
    match stats_inner(state, id, headers).await {
        Some(stats) => Json(stats),
        None => Json(json!({"status":"inactive", "html":""})),
    }
}

async fn stats_inner(state: Web, id: i64, headers: HeaderMap) -> Option<Value> {
    let item = state.db.item(id).await.ok()??;
    if item.kind != 0 || item.appid.as_deref() != Some(QBITTORRENT) || has_roles(&item) {
        return None;
    }
    if item.user_id != 0
        && actor(&state, &headers).await.ok()? != Some(item.user_id)
        && !state.db.user(item.user_id).await.ok()??.public_front
    {
        return None;
    }
    let _permit = state.outbound.try_acquire().ok()?;
    let (credentials, base) = Credentials::saved(&item)?;
    let torrents = apps::torrents(base, credentials, state.config.allow_internal_requests)
        .await
        .ok()?;
    let seeds = torrents.iter().filter(|torrent| torrent.progress == 1.0).count();
    let leech = torrents.len() - seeds;
    let (download, upload) = torrents.iter().fold((0_u64, 0_u64), |(down, up), torrent| {
        (
            down.saturating_add(torrent.dlspeed),
            up.saturating_add(torrent.upspeed),
        )
    });
    let html = state
        .views
        .render_json(
            "stats",
            &json!({
                "leech_count": leech, "seed_count": seeds, "download_rate": download,
                "upload_rate": upload, "title": item.title,
            }),
        )
        .ok()?;
    Some(json!({"status": if leech == 0 { "inactive" } else { "active" }, "html": html}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt as _;

    #[tokio::test]
    async fn nginx_http_basic_middleware_enforces_gate() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("nginx/site-confs");
        std::fs::create_dir_all(&sites).unwrap();
        std::fs::write(
            sites.join("default.conf"),
            r#"server { auth_basic "Private"; auth_basic_user_file /config/nginx/.htpasswd; }"#,
        )
        .unwrap();
        std::fs::write(
            root.path().join("nginx/.htpasswd"),
            "editor:{SHA}+TEPeFoRJV8JdfOsnlz+4wcIEO4=\n",
        )
        .unwrap();
        let config = Config::from_sources(
            root.path(),
            root.path().join("local.env"),
            [("DB_DATABASE", ":memory:")],
        )
        .unwrap();
        let db = OxdallDb::connect(&config.database).await.unwrap();
        let app = router(config, db).unwrap();
        for (authorization, status) in [
            (None, StatusCode::UNAUTHORIZED),
            (Some("Basic bm90Om1hdGNoZWQ="), StatusCode::UNAUTHORIZED),
            (Some("Basic ZWRpdG9yOmZpeHR1cmUtcGFzc3dvcmQ="), StatusCode::OK),
        ] {
            let mut req = Request::builder().uri("/health");
            if let Some(authorization) = authorization {
                req = req.header(header::AUTHORIZATION, authorization);
            }
            let res = app
                .clone()
                .oneshot(req.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), status);
            assert_eq!(
                res.headers().contains_key(header::WWW_AUTHENTICATE),
                status == StatusCode::UNAUTHORIZED
            );
        }
    }
}
