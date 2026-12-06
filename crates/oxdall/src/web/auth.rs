use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    sync::Mutex,
    time::{Duration, Instant},
};

use axum::{
    body::{Body, to_bytes},
    extract::{ConnectInfo, Extension, Form, FromRequest, Multipart, Path, Request, State},
    http::{HeaderMap, Method, StatusCode, header, uri::Authority},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::data::{Item, User};

use super::{Web, WebResult, basic, internal, session::Sessions, views};

pub(super) const MAX_BODY: usize = 2 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Access {
    pub profile: i64,
    pub writable: bool,
    pub protected: bool,
    pub roles: HashSet<String>,
    pub csrf: String,
}

impl Access {
    pub fn sees(&self, item: &Item) -> bool {
        (item.user_id == 0 || item.user_id == self.profile)
            && (!super::has_roles(item) || item.role.as_ref().is_some_and(|r| self.roles.contains(r)))
    }

    pub fn edits(&self, item: &Item) -> bool {
        self.writable && self.sees(item) && (item.user_id == self.profile || self.profile == 1)
    }
}

type RateKey = (Option<IpAddr>, i64);
type RateWindow = (Instant, u16);

#[derive(Default)]
pub(super) struct Limit(Mutex<HashMap<RateKey, RateWindow>>);

impl Limit {
    pub fn take(&self, peer: Option<IpAddr>, bucket: i64, max: u16) -> bool {
        let Ok(mut slots) = self.0.lock() else {
            return false;
        };
        let now = Instant::now();
        slots.retain(|_, (time, _)| now.duration_since(*time) < Duration::from_secs(60));
        let key = (peer, bucket);
        if slots.len() >= 4096 && !slots.contains_key(&key) {
            return false;
        }
        let (_, used) = slots.entry(key).or_insert((now, 0));
        if *used == max {
            return false;
        }
        *used += 1;
        true
    }
}

fn one_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let result = values.next()?.to_str().ok()?;
    (values.next().is_none() && !result.is_empty()).then_some(result)
}

fn trusted(state: &Web, headers: &HeaderMap, peer: Option<IpAddr>) -> bool {
    let Some(peer) = peer.map(|ip| ip.to_canonical()) else {
        return false;
    };
    let Some(host) = one_header(headers, "host")
        .filter(|host| !host.contains('@'))
        .and_then(|host| host.parse::<Authority>().ok())
    else {
        return false;
    };
    state.config.trusted_hosts.iter().any(|entry| {
        if entry.parse::<Authority>().is_ok_and(|v| v.port().is_some()) {
            host.as_str().eq_ignore_ascii_case(entry)
        } else {
            host.host().eq_ignore_ascii_case(entry)
        }
    }) && state.config.trusted_proxies.iter().any(|entry| {
        entry.parse::<IpAddr>().is_ok_and(|ip| ip.to_canonical() == peer)
            || entry.parse::<ipnet::IpNet>().is_ok_and(|net| net.contains(&peer))
    })
}

async fn peer_identity(
    state: &Web,
    headers: &HeaderMap,
    peer: Option<IpAddr>,
) -> WebResult<(Option<User>, HashSet<String>)> {
    if trusted(state, headers, peer) {
        let name = one_header(headers, "remote_user");
        if let Some(name) = name.filter(|name| name.len() <= 255)
            && let Some(user) = state.db.user_by_name(name).await.map_err(internal)?
            && user.username == name
        {
            let roles = one_header(headers, &state.config.trusted_role_header)
                .unwrap_or("")
                .split(&state.config.trusted_role_delimiter)
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .map(str::to_owned)
                .collect();
            return Ok((Some(user), roles));
        }
    }
    if let Some((name, password)) = basic(headers)
        && let Some(user) = state.db.user_by_name(&name).await.map_err(internal)?
        && verify(state, &user, password).await?
    {
        return Ok((Some(user), HashSet::new()));
    }
    Ok((None, HashSet::new()))
}

async fn verify(state: &Web, user: &User, password: Vec<u8>) -> WebResult<bool> {
    let Some(hash) = user.password.clone() else {
        return Ok(false);
    };
    let permit = state
        .passwords
        .clone()
        .try_acquire_owned()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(tokio::task::spawn_blocking(move || {
        let _permit = permit;
        crate::nginx_gate::verify_bcrypt(&password, &hash)
    })
    .await
    .unwrap_or(false))
}

pub(super) async fn gate(State(state): State<Web>, request: Request, next: Next) -> Response {
    authorize(state, request, next)
        .await
        .unwrap_or_else(IntoResponse::into_response)
}

fn accepts_json(request: &Request) -> bool {
    let path = request.uri().path();
    path.starts_with("/api/")
        || path.starts_with("/get_stats/")
        || path.starts_with("/items/websitelookup/")
        || matches!(
            path,
            "/appload" | "/test_config" | "/order" | "/search/items" | "/search/autocomplete"
        )
        || ["accept", "content-type"].iter().any(|header| {
            request
                .headers()
                .get(*header)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.contains("application/json"))
        })
}

async fn authorize(state: Web, mut request: Request, next: Next) -> WebResult<Response> {
    let path = request.uri().path();
    let safe = matches!(*request.method(), Method::GET | Method::HEAD);
    let custom_asset = matches!(path, "/assets/custom.css" | "/assets/custom.js");
    if safe
        && !custom_asset
        && (path == "/health" || path.starts_with("/assets/") || path.starts_with("/build/"))
    {
        return Ok(next.run(request).await);
    }
    let entry = matches!(path, "/login" | "/userselect")
        || path.starts_with("/autologin/")
        || (!safe
            && path
                .strip_prefix("/userselect/")
                .is_some_and(|v| v.parse::<i64>().is_ok()));
    let public = safe
        && (custom_asset
            || matches!(path, "/" | "/search/items" | "/background/geometric.svg")
            || path.starts_with("/get_stats/")
            || path.starts_with("/storage/")
            || path.starts_with("/app-icons/")
            || path.starts_with("/item-icons/")
            || path.strip_prefix("/tag/").is_some_and(|v| !v.contains('/')));
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|v| v.0.ip());
    let saved = state.sessions.read(request.headers());
    let selected_id = saved.as_ref().map_or(1, |(v, _)| v.profile);
    let selected = match state.db.user(selected_id).await.map_err(internal)? {
        Some(u) => u,
        None => state
            .db
            .user(1)
            .await
            .map_err(internal)?
            .ok_or(StatusCode::UNAUTHORIZED)?,
    };
    let (identity, roles) = peer_identity(&state, request.headers(), peer).await?;
    let profile = identity.as_ref().unwrap_or(&selected);
    let matching = saved.as_ref().filter(|(v, _)| v.profile == profile.id);
    let proof_valid = matching.and_then(|(v, _)| v.proof.as_deref()).is_some_and(|v| {
        subtle::ConstantTimeEq::ct_eq(v.as_bytes(), state.sessions.proof(profile).as_bytes()).into()
    });
    let protected = profile.password.is_some();
    let writable = !protected || identity.is_some() || proof_valid;
    if !(entry || writable || (public && profile.public_front)) {
        if !profile.public_front && !accepts_json(&request) {
            return Ok(Redirect::to(&state.path("/login")).into_response());
        }
        return Err(if profile.public_front {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::UNAUTHORIZED
        });
    }
    if (path == "/users" || path.starts_with("/users/")) && !(writable && profile.id == 1) {
        return Err(StatusCode::FORBIDDEN);
    }

    let usable = matching.filter(|(v, _)| v.proof.is_none() || proof_valid);
    let claims = match usable {
        Some((v, _)) => v.clone(),
        None => state.sessions.claims(profile.id, None).map_err(internal)?,
    };

    if !safe
        && matches!(
            *request.method(),
            Method::POST | Method::PUT | Method::PATCH | Method::DELETE
        )
    {
        if usable.is_none()
            || request.headers().get(header::ORIGIN).is_some_and(|origin| {
                let mut url = state.config.app_url.clone();
                if state.config.force_https {
                    let _ = url.set_scheme("https");
                }
                origin.as_bytes() != url.origin().ascii_serialization().as_bytes()
            })
            || request
                .headers()
                .get("sec-fetch-site")
                .is_some_and(|value| value == "cross-site")
        {
            return Err(StatusCode::FORBIDDEN);
        }
        let token = one_header(request.headers(), "x-csrf-token");
        if let Some(token) = token {
            if !state.sessions.check_csrf(&claims, token) {
                return Err(StatusCode::FORBIDDEN);
            }
        } else {
            let (parts, body) = request.into_parts();
            let content_type = parts
                .headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(';').next())
                .unwrap_or("");
            let mode = match content_type {
                "application/x-www-form-urlencoded" => false,
                "multipart/form-data" => true,
                _ => return Err(StatusCode::FORBIDDEN),
            };
            let bytes = to_bytes(body, MAX_BODY)
                .await
                .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
            if mode {
                let mut probe = Request::new(Body::from(bytes.clone()));
                *probe.headers_mut() = parts.headers.clone();
                let mut form = Multipart::from_request(probe, &state)
                    .await
                    .map_err(|_| StatusCode::FORBIDDEN)?;
                let mut found = false;
                while let Some(field) = form.next_field().await.map_err(|_| StatusCode::FORBIDDEN)? {
                    if field.name() == Some("_token") {
                        if found
                            || !field
                                .text()
                                .await
                                .is_ok_and(|token| state.sessions.check_csrf(&claims, &token))
                        {
                            return Err(StatusCode::FORBIDDEN);
                        }
                        found = true;
                    }
                }
                if !found {
                    return Err(StatusCode::FORBIDDEN);
                }
            } else {
                let mut fields = url::form_urlencoded::parse(&bytes).filter(|(k, _)| k == "_token");
                if !fields
                    .next()
                    .is_some_and(|(_, token)| state.sessions.check_csrf(&claims, &token))
                    || fields.next().is_some()
                {
                    return Err(StatusCode::FORBIDDEN);
                }
            }
            request = Request::from_parts(parts, Body::from(bytes));
        }
    }
    let csrf = state.sessions.csrf(&claims);
    request.extensions_mut().insert(Access {
        profile: profile.id,
        protected,
        writable,
        csrf: csrf.clone(),
        roles,
    });
    let mut response = next.run(request).await;
    if !response.headers().contains_key(header::SET_COOKIE) {
        if usable.is_none() || usable.is_some_and(|(_, remembered)| *remembered) {
            state.sessions.set_session(response.headers_mut(), &claims);
        }
        if let Ok(value) = csrf.parse() {
            response.headers_mut().insert("x-csrf-token", value);
        }
    }
    Ok(response)
}

pub(super) async fn login_page(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
) -> WebResult<Response> {
    if !access.protected {
        return Ok(Redirect::to(&state.path("/")).into_response());
    }
    let user = state
        .db
        .user(access.profile)
        .await
        .map_err(internal)?
        .ok_or(StatusCode::NOT_FOUND)?;
    views::render(
        &state,
        &access,
        "auth.login",
        "Sign in",
        &json!({"username":user.username}),
    )
    .await
}

pub(super) async fn select_page(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
) -> WebResult<Response> {
    let users = state
        .db
        .users()
        .await
        .map_err(internal)?
        .into_iter()
        .map(|u| json!({"username":u.username,"path":state.path(&format!("/userselect/{}", u.id))}))
        .collect::<Vec<_>>();
    views::render(
        &state,
        &access,
        "userselect",
        "Select profile",
        &json!({"profiles":users}),
    )
    .await
}

#[derive(Deserialize)]
pub(super) struct Login {
    password: String,
}

pub(super) async fn login(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Form(input): Form<Login>,
) -> WebResult<Response> {
    if !state.limit.take(peer.map(|v| v.0.0.ip()), access.profile, 10) {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    let user = state
        .db
        .user(access.profile)
        .await
        .map_err(internal)?
        .ok_or(StatusCode::UNAUTHORIZED)?;
    if !verify(&state, &user, input.password.into_bytes()).await? {
        return Err(StatusCode::UNAUTHORIZED);
    }
    transition(&state, user.id, Some(&user))
}

pub(super) async fn select(State(state): State<Web>, Path(id): Path<i64>) -> WebResult<Response> {
    if state.db.user(id).await.map_err(internal)?.is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    transition(&state, id, None)
}

pub(super) async fn logout(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
) -> WebResult<Response> {
    if access.protected && access.writable {
        let nonce = Sessions::random().map_err(internal)?;
        state
            .db
            .revoke_remember(access.profile, &nonce)
            .await
            .map_err(internal)?;
    }
    transition(&state, access.profile, None)
}

pub(super) async fn autologin(State(state): State<Web>, Path(token): Path<String>) -> WebResult<Response> {
    if token.len() != 36 || !Uuid::parse_str(&token).is_ok_and(|id| !id.is_nil()) {
        return Err(StatusCode::NOT_FOUND);
    }
    let user = state
        .db
        .user_by_autologin(&token)
        .await
        .map_err(internal)?
        .ok_or(StatusCode::NOT_FOUND)?;
    transition(&state, user.id, Some(&user))
}

fn transition(state: &Web, profile: i64, proof: Option<&User>) -> WebResult<Response> {
    let claims = state.sessions.claims(profile, proof).map_err(internal)?;
    let mut response =
        Redirect::to(&state.path(if proof.is_some() { "/" } else { "/login" })).into_response();
    state.sessions.set_session(response.headers_mut(), &claims);
    state
        .sessions
        .set_remember(response.headers_mut(), proof.map(|_| &claims));
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        axum::http::HeaderValue::from_static("no-referrer"),
    );
    Ok(response)
}
