//! Axum routes for the Heimdall tile editor, live stats, and Oxdall health.

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use oxblade::{engine::Environment, loader::MemoryLoader};
use serde_json::{Value, json};
use tokio::sync::Semaphore;

mod apps_routes;
mod auth;
mod dashboard;
pub(crate) mod exchange;
mod media_routes;
mod search_routes;
mod session;
mod views;

use crate::{
    Result,
    apps::{catalog, spec},
    config::Config,
    data::OxdallDb,
    i18n::Catalog,
    nginx_gate::{self, NginxAccessPolicy},
};

#[derive(Clone)]
struct Web {
    config: Arc<Config>,
    db: OxdallDb,
    apps: Arc<catalog::Catalog>,
    specs: Arc<spec::Specs>,
    views: Arc<Environment<MemoryLoader>>,
    catalog: Catalog,
    policy: NginxAccessPolicy,
    passwords: Arc<Semaphore>,
    outbound: Arc<Semaphore>,
    sessions: Arc<session::Sessions>,
    limit: Arc<auth::Limit>,
}

/// Constructs the router after checking the nginx cutover policy.
///
/// Wait for success before binding a listener. For trusted proxy authentication,
/// serve the router using Axum connect info with the direct peer socket address.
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
    router_with_policy(config, db, policy)
}

pub(crate) fn router_with_policy(config: Config, db: OxdallDb, policy: NginxAccessPolicy) -> Result<Router> {
    let db = db.with_credentials(&config)?;
    let catalog = Catalog::embedded()?;
    let views = views::environment(catalog.clone());
    let sessions = Arc::new(session::Sessions::new(&config)?);
    let apps = catalog::Catalog::load().map_err(|_| crate::OxdallError::InvalidConfig {
        key: "embedded app catalog".into(),
    })?;
    let specs = spec::Specs::load(&apps)?;
    let state = Web {
        config: Arc::new(config),
        db,
        apps: Arc::new(apps),
        specs: Arc::new(specs),
        views: Arc::new(views),
        catalog,
        policy,
        passwords: Arc::new(Semaphore::new(4)),
        outbound: Arc::new(Semaphore::new(16)),
        sessions,
        limit: Arc::new(auth::Limit::default()),
    };
    let routes = Router::new()
        .route("/health", get(health))
        .merge(apps_routes::routes())
        .route("/login", get(auth::login_page).post(auth::login))
        .route("/logout", post(auth::logout))
        .route("/userselect", get(auth::select_page))
        .route("/userselect/{id}", post(auth::select))
        .route("/autologin/{token}", get(auth::autologin))
        .merge(dashboard::routes())
        .merge(exchange::routes())
        .merge(media_routes::routes())
        .merge(search_routes::routes())
        .layer(DefaultBodyLimit::max(auth::MAX_BODY))
        .layer(middleware::from_fn_with_state(state.clone(), auth::gate))
        .with_state(state.clone());
    let prefix = state.config.app_url.path().trim_end_matches('/');
    let router = if prefix.is_empty() {
        routes
    } else {
        Router::new().nest(prefix, routes).route(
            &format!("{prefix}/"),
            get({
                let go = prefix.to_owned();
                move || async move { axum::response::Redirect::to(&go) }
            }),
        )
    };
    Ok(router.layer(middleware::from_fn_with_state(state, nginx_auth)))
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

#[derive(Clone, Copy)]
pub(crate) struct RequestIsTls(pub bool);

async fn nginx_auth(State(state): State<Web>, request: Request, next: Next) -> Response {
    if let NginxAccessPolicy::BasicAuth(store) = &state.policy {
        let Some((username, password)) = basic(request.headers()) else {
            return challenge();
        };
        let attempt = match state
            .limit
            .basic_attempt(auth::peer_address(&request), &username, true)
        {
            Ok(attempt) => attempt,
            Err(status) => return status.into_response(),
        };
        let store = store.clone();
        let Ok(permit) = state.passwords.clone().try_acquire_owned() else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let valid = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.verify(&username, &password)
        })
        .await
        .unwrap_or(false);
        if !valid {
            attempt.failed();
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

impl Web {
    fn path(&self, suffix: &str) -> String {
        let base = self.config.app_url.path().trim_end_matches('/');
        if suffix == "/" && !base.is_empty() {
            return base.to_owned();
        }
        format!("{base}{suffix}")
    }

    fn www(&self) -> std::path::PathBuf {
        self.config.config_dir.join("www")
    }
}

type WebResult<T> = std::result::Result<T, StatusCode>;

fn internal(_: crate::OxdallError) -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

async fn health(State(state): State<Web>) -> WebResult<Json<Value>> {
    let (items, users) = state.db.health_counts().await.map_err(internal)?;
    Ok(Json(json!({"status":"ok", "items":items, "users":users})))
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
        for index in 0..11 {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/health")
                        .header(header::AUTHORIZATION, "Basic ZWRpdG9yOmluY29ycmVjdA==")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                if index == 10 {
                    StatusCode::TOO_MANY_REQUESTS
                } else {
                    StatusCode::UNAUTHORIZED
                }
            );
        }
    }
}
