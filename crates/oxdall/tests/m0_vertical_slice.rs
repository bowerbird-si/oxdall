//! Authorize the real editor routes and poll a cookie-authenticated qBittorrent mock.
#![cfg(test)]

#[cfg(test)]
mod common;

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Form, Json, Router,
    body::{Body, to_bytes},
    extract::State,
    http::{HeaderMap, Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use oxdall::{config::Config, data::OxdallDb, web};
use serde::Deserialize;
use serde_json::{Value, json};
use tower::ServiceExt as _;

const APP: &str = "3ebd4dd8afe6308e392ccf09e3516eee99a1e8df";

#[derive(Clone)]
struct Mock {
    logins: Arc<AtomicUsize>,
    which_case: Arc<AtomicUsize>,
    cases: Arc<Value>,
}

#[derive(Deserialize)]
struct Login {
    username: String,
    password: String,
}

async fn login(State(mock): State<Mock>, Form(login): Form<Login>) -> Response {
    mock.logins.fetch_add(1, Ordering::SeqCst);
    if login.username != "qbit-fixture" || login.password != "torrent-fixture-secret" {
        return "Fails.".into_response();
    }
    (
        [(header::SET_COOKIE, "SID=fixture-cookie; HttpOnly; Path=/qbit")],
        "Ok.",
    )
        .into_response()
}

fn has_cookie(headers: &HeaderMap) -> bool {
    headers
        .get(header::COOKIE)
        .is_some_and(|cookie| cookie == "SID=fixture-cookie")
}

async fn version(headers: HeaderMap) -> Response {
    if has_cookie(&headers) {
        "v5.0.0".into_response()
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

async fn torrents(State(mock): State<Mock>, headers: HeaderMap) -> Response {
    if !has_cookie(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let case = &mock.cases["cases"][mock.which_case.load(Ordering::SeqCst)];
    Json(json!([case["torrent"]])).into_response()
}

async fn request(
    app: &Router,
    path: &str,
    body: Option<Value>,
    credential: Option<&str>,
) -> (StatusCode, String) {
    let mut req = Request::builder().uri(path);
    if let Some(credential) = credential {
        req = req.header(header::AUTHORIZATION, credential);
    }
    let body = if let Some(body) = body {
        let session = app
            .clone()
            .oneshot({
                let mut req = Request::builder().uri("/");
                if let Some(credential) = credential {
                    req = req.header(header::AUTHORIZATION, credential);
                }
                req.body(Body::empty()).unwrap()
            })
            .await
            .unwrap();
        let cookie = session.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        req = req
            .header(header::COOKIE, cookie)
            .header("x-csrf-token", session.headers()["x-csrf-token"].clone());

        req = req
            .method("POST")
            .header(header::CONTENT_TYPE, "application/json");
        Body::from(body.to_string())
    } else {
        Body::empty()
    };
    let response = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn qbittorrent_editor_and_live_stats() {
    let mock = Mock {
        logins: Arc::new(0.into()),
        which_case: Arc::new(0.into()),
        cases: Arc::new(serde_json::from_str(include_str!("fixtures/qbittorrent.json")).unwrap()),
    };
    let mock_router = Router::new()
        .route("/qbit/api/v2/auth/login", post(login))
        .route("/qbit/api/v2/app/version", get(version))
        .route("/qbit/api/v2/torrents/info", get(torrents))
        .with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mock_task = tokio::spawn(async move { axum::serve(listener, mock_router).await.unwrap() });
    let base = format!("http://{address}/qbit");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("heimdall.sqlite");
    let config = Config::from_sources(
        dir.path(),
        dir.path().join(".env"),
        [
            ("DB_DATABASE", path.to_str().unwrap()),
            ("ALLOW_INTERNAL_REQUESTS", "true"),
        ],
    )
    .unwrap();
    let pool = common::prepare(&path).await;
    let saved = json!({"username": "qbit-fixture","password":"torrent-fixture-secret","override_url":base});
    sqlx::query("UPDATE items SET description = ? WHERE id IN (12, 13)")
        .bind(saved.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let db = OxdallDb::connect(&config.database).await.unwrap();
    assert!(db.rename_item(12, "<span>Fixture title</span>").await.unwrap());
    let app = web::router(config, db).unwrap();
    let auth = format!(
        "Basic {}",
        STANDARD.encode(format!("editor:{}", common::EDITOR_PASSWORD))
    );

    // No password-bearing profile, or the wrong tile's profile, sees the secret.
    for (who, id) in [(None, 12), (Some(auth.as_str()), 13), (Some(auth.as_str()), 10)] {
        let (code, body) = request(&app, "/appload", Some(json!({"app":APP,"item_id":id})), who).await;
        assert_eq!(code, StatusCode::OK);
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["name"], "qBittorrent");
        assert!(body.get("appvalue").is_none());
    }
    let (code, body) = request(
        &app,
        "/appload",
        Some(json!({"app":APP,"item_id":12})),
        Some(&auth),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let metadata: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(metadata["appvalue"], saved.to_string());
    let (code, view) = request(&app, "/view/qBittorrent", None, Some(&auth)).await;
    assert_eq!(code, StatusCode::OK);
    assert!(view.contains("config[password]") && !view.contains("torrent-fixture-secret"));
    assert_eq!(
        request(&app, "/view/PrivateApp", None, None).await.0,
        StatusCode::NOT_FOUND
    );

    let test = json!({"data":{"type":APP,"id":12,"url":base,"password":null}});
    for (who, value) in [
        (None, test.clone()),
        (
            Some(auth.as_str()),
            json!({"appid":APP,"item_id":13,"url":base,"password":null}),
        ),
        (
            Some(auth.as_str()),
            json!({"appid":APP,"item_id":12,"url":"http://127.0.0.1:1/qbit","password":null}),
        ),
        (
            Some(auth.as_str()),
            json!({"appid":APP,"item_id":14,"url":base,"password":null}),
        ),
    ] {
        assert_eq!(
            request(&app, "/test_config", Some(value), who).await.0,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(mock.logins.load(Ordering::SeqCst), 0);
    assert_eq!(
        request(&app, "/test_config", Some(test), Some(&auth)).await.0,
        StatusCode::OK
    );

    let empty = json!({"status":"inactive","html":""});
    for id in [12, 14] {
        let (_, stats) = request(&app, &format!("/get_stats/{id}"), None, None).await;
        assert_eq!(serde_json::from_str::<Value>(&stats).unwrap(), empty);
    }
    for i in [0, 1] {
        mock.which_case.store(i, Ordering::SeqCst);
        let (code, stats) = request(&app, "/get_stats/12", None, Some(&auth)).await;
        assert_eq!(code, StatusCode::OK);
        let stats: Value = serde_json::from_str(&stats).unwrap();
        assert_eq!(stats["status"], mock.cases["cases"][i]["status"]);
        let html = stats["html"].as_str().unwrap();
        if i == 0 {
            assert!(html.contains("&lt;span&gt;Fixture title&lt;/span&gt;"), "{html}");
            assert!(!html.contains("<script>"));
            assert!(!html.contains("&lt;script&gt;fixture&lt;/script&gt;"));
        }
    }
    assert_eq!(mock.logins.load(Ordering::SeqCst), 3);
    mock_task.abort();
}
