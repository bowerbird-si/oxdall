//! Exercise the real Axum routes against synthetic, local connector responses.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use oxdall::{config::Config, data::OxdallDb, web};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{SqlitePool, sqlite::SqliteConnectOptions};
use tower::ServiceExt as _;

const INACTIVE: &str = r#"{"status":"inactive","html":""}"#;
const MALICIOUS: &str = "<script>alert(1)</script>";

struct Site {
    _root: tempfile::TempDir,
    db: OxdallDb,
    config: Config,
    pool: SqlitePool,
    app: Router,
    cookie: String,
    csrf: String,
}

struct Reply(StatusCode, HeaderMap, String);

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.2).unwrap()
    }
}

impl Site {
    async fn new() -> Self {
        Self::with_profile(true, 1).await
    }

    async fn with_profile(allow_internal: bool, profile: i64) -> Self {
        let root = tempfile::tempdir().unwrap();
        let db_path = root.path().join("heimdall.sqlite");
        let config = Config::from_sources(
            root.path(),
            root.path().join(".env"),
            [
                ("DB_DATABASE", db_path.to_str().unwrap()),
                (
                    "ALLOW_INTERNAL_REQUESTS",
                    if allow_internal { "true" } else { "false" },
                ),
            ],
        )
        .unwrap();
        let db = OxdallDb::connect(&config.database).await.unwrap();
        let pool = SqlitePool::connect_with(SqliteConnectOptions::new().filename(db_path))
            .await
            .unwrap();
        let app = web::router(config.clone(), db.clone()).unwrap();
        let mut home = route(&app, Request::builder().uri("/").body(Body::empty()).unwrap()).await;
        if profile != 1 {
            sqlx::query(
                "INSERT INTO users (id, username, email) VALUES (?, 'editor', 'editor@example.test')",
            )
            .bind(profile)
            .execute(&pool)
            .await
            .unwrap();
            let cookie = home.1[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap();
            let selected = route(
                &app,
                Request::builder()
                    .method("POST")
                    .uri(format!("/userselect/{profile}"))
                    .header(header::COOKIE, cookie)
                    .header("x-csrf-token", &home.1["x-csrf-token"])
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(selected.0, StatusCode::SEE_OTHER);
            let session = selected.1[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap();
            let mut selected_home = route(
                &app,
                Request::builder()
                    .uri("/")
                    .header(header::COOKIE, session)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            selected_home
                .1
                .insert(header::SET_COOKIE, session.parse().unwrap());
            home = selected_home;
        }
        assert_eq!(home.0, StatusCode::OK, "{}", home.2);
        let cookie = home.1[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .into();
        let csrf = home.1["x-csrf-token"].to_str().unwrap().into();
        Self {
            _root: root,
            db,
            config,
            pool,
            app,
            cookie,
            csrf,
        }
    }

    async fn get(&self, path: &str) -> Reply {
        route(
            &self.app,
            Request::builder()
                .uri(path)
                .header(header::COOKIE, &self.cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
    }

    async fn post(&self, path: &str, data: Value) -> Reply {
        route(
            &self.app,
            Request::builder()
                .method("POST")
                .uri(path)
                .header(header::COOKIE, &self.cookie)
                .header("x-csrf-token", &self.csrf)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(data.to_string()))
                .unwrap(),
        )
        .await
    }

    async fn tile(&self, appid: &str, url: &str, config: &Value) -> i64 {
        self.db
            .insert_tile(MALICIOUS, url, 1, Some(appid), Some(&config.to_string()))
            .await
            .unwrap()
    }
}

async fn route(app: &Router, req: Request) -> Reply {
    let (meta, data) = app.clone().oneshot(req).await.unwrap().into_parts();
    let data = to_bytes(data, 3 * 1024 * 1024).await.unwrap();
    Reply(
        meta.status,
        meta.headers,
        String::from_utf8_lossy(&data).into_owned(),
    )
}

#[derive(Clone, Deserialize)]
struct Exchange {
    path: String,
    response: Value,
    #[serde(default)]
    query: BTreeMap<String, String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    method: Option<String>,
    body: Option<Value>,
    #[serde(default)]
    reply_headers: BTreeMap<String, String>,
    status: Option<u16>,
}

#[derive(Deserialize)]
struct Identity {
    appid: String,
    name: String,
    settings: Value,
    test: Vec<Exchange>,
    poll: Vec<Exchange>,
    labels: BTreeMap<String, String>,
    status: String,
    variants: Vec<Variant>,
}

#[derive(Deserialize)]
struct Variant {
    settings: Value,
    poll: Vec<Exchange>,
    test: Option<Vec<Exchange>>,
    labels: BTreeMap<String, String>,
    status: String,
}

struct Mock {
    url: String,
    steps: Arc<Mutex<VecDeque<Exchange>>>,
    task: tokio::task::JoinHandle<()>,
}
impl Mock {
    async fn start(steps: &[Exchange]) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let steps = Arc::new(Mutex::new(VecDeque::from(steps.to_vec())));
        let app = Router::new().fallback(mock_exchange).with_state(steps.clone());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { url, steps, task }
    }

    fn assert_consumed(&self) {
        assert!(self.steps.lock().unwrap().is_empty(), "expected more requests");
    }
}
impl Drop for Mock {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn mock_exchange(State(steps): State<Arc<Mutex<VecDeque<Exchange>>>>, req: Request) -> Response {
    let next = steps.lock().unwrap().pop_front().expect("unexpected request");
    let (parts, body) = req.into_parts();
    assert_eq!(parts.method.as_str(), next.method.as_deref().unwrap_or("GET"));
    assert_eq!(parts.uri.path(), next.path);
    let query: BTreeMap<String, String> =
        url::form_urlencoded::parse(parts.uri.query().unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
    assert_eq!(query, next.query);
    for (name, value) in next.headers {
        if let Some(name) = name.strip_prefix('!') {
            assert!(!parts.headers.contains_key(name), "unexpected header {name}");
        } else {
            assert_eq!(parts.headers[name.as_str()], value, "{name}");
        }
    }
    let bytes = to_bytes(body, 64 * 1024).await.unwrap();
    if let Some(expected) = next.body {
        let sent: Value = if parts.headers[header::CONTENT_TYPE] == "application/x-www-form-urlencoded" {
            json!(
                url::form_urlencoded::parse(&bytes)
                    .into_owned()
                    .collect::<BTreeMap<_, _>>()
            )
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        assert_eq!(sent, expected);
    } else {
        assert!(bytes.is_empty());
    }
    let mut res = Response::builder().status(next.status.unwrap_or(200));
    for (name, value) in next.reply_headers {
        res = res.header(name, value);
    }
    let body = next
        .response
        .as_str()
        .map_or_else(|| next.response.to_string(), str::to_owned);
    res.body(Body::from(body)).unwrap()
}

fn merge(base: &Value, extra: &Value) -> Value {
    let mut result = base.clone();
    result
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    result
}

async fn stats_case(
    site: &Site,
    appid: &str,
    settings: &Value,
    steps: &[Exchange],
    labels: &BTreeMap<String, String>,
    status: &str,
) {
    let mock = Mock::start(steps).await;
    let id = site.tile(appid, &mock.url, settings).await;
    let reply = site.get(&format!("/get_stats/{id}")).await;
    assert_eq!(reply.0, StatusCode::OK);
    let reply = reply.json();
    assert_eq!(reply["status"], status, "{reply}");
    let html = reply["html"].as_str().unwrap();
    assert!(!html.contains("<script>"), "{html}");
    if labels.is_empty() {
        assert_eq!(html, "");
    } else {
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"), "{html}");
        for (label, value) in labels {
            let label = label.replace('<', "&lt;").replace('>', "&gt;");
            assert!(
                html.contains(&format!(">{label}</span> <strong>{value}</strong>")),
                "{html}"
            );
        }
    }
    mock.assert_consumed();
}

async fn test_case(site: &Site, appid: &str, settings: &Value, steps: &[Exchange], expected: StatusCode) {
    let mock = Mock::start(steps).await;
    let id = site.tile(appid, &mock.url, settings).await;
    // Submit the same non-secret settings but supply no secrets in the browser payload.
    let mut payload = settings.clone();
    for secret in ["apikey", "api_key", "password", "token"] {
        payload.as_object_mut().unwrap().remove(secret);
    }
    let payload = merge(&payload, &json!({"appid":appid,"item_id":id,"url":mock.url}));
    let reply = site.post("/test_config", payload).await;
    assert_eq!(reply.0, expected, "{}", reply.2);
    if expected == StatusCode::OK {
        assert_eq!(reply.json(), json!({"status":"ok"}));
    }
    mock.assert_consumed();
}

async fn identity(text: &str) {
    let fixture: Identity = serde_json::from_str(text).unwrap();
    let site = Site::new().await;
    let appid = fixture.appid.as_str();
    let view = site.get(&format!("/view/{}.config", fixture.name)).await;
    assert_eq!(view.0, StatusCode::OK);
    assert!(view.2.contains("config[override_url]"));
    for key in fixture.settings.as_object().unwrap().keys() {
        assert!(view.2.contains(&format!("config[{key}]")), "{}", view.2);
    }
    test_case(&site, appid, &fixture.settings, &fixture.test, StatusCode::OK).await;
    stats_case(
        &site,
        appid,
        &fixture.settings,
        &fixture.poll,
        &fixture.labels,
        &fixture.status,
    )
    .await;
    for variant in fixture.variants {
        let settings = merge(&fixture.settings, &variant.settings);
        if let Some(steps) = variant.test {
            test_case(&site, appid, &settings, &steps, StatusCode::OK).await;
        }
        stats_case(
            &site,
            appid,
            &settings,
            &variant.poll,
            &variant.labels,
            &variant.status,
        )
        .await;
    }
    // Authentication and upstream failures must never render the remote error body.
    let broken_poll = Exchange {
        status: Some(401),
        response: json!(MALICIOUS),
        ..fixture.poll[0].clone()
    };
    stats_case(
        &site,
        appid,
        &fixture.settings,
        &[broken_poll],
        &BTreeMap::new(),
        "inactive",
    )
    .await;
    let broken_test = Exchange {
        status: Some(403),
        response: json!(MALICIOUS),
        ..fixture.test[0].clone()
    };
    test_case(
        &site,
        appid,
        &fixture.settings,
        &[broken_test],
        StatusCode::BAD_GATEWAY,
    )
    .await;
}

#[tokio::test]
async fn sonarr() {
    identity(include_str!("fixtures/m2/sonarr.json")).await;
}

#[tokio::test]
async fn radarr() {
    identity(include_str!("fixtures/m2/radarr.json")).await;
}

#[tokio::test]
async fn prowlarr() {
    identity(include_str!("fixtures/m2/prowlarr.json")).await;
}

#[tokio::test]
async fn bazarr() {
    identity(include_str!("fixtures/m2/bazarr.json")).await;
}

#[tokio::test]
async fn plex() {
    identity(include_str!("fixtures/m2/plex.json")).await;
}

#[tokio::test]
async fn jellyfin() {
    identity(include_str!("fixtures/m2/jellyfin.json")).await;
}

#[tokio::test]
async fn tautulli() {
    identity(include_str!("fixtures/m2/tautulli.json")).await;
}

#[tokio::test]
async fn seerr() {
    identity(include_str!("fixtures/m2/seerr.json")).await;
}

#[tokio::test]
async fn jellyseerr() {
    identity(include_str!("fixtures/m2/jellyseerr.json")).await;
}

#[tokio::test]
async fn overseerr() {
    identity(include_str!("fixtures/m2/overseerr.json")).await;
}

#[tokio::test]
async fn qbittorrent() {
    identity(include_str!("fixtures/m2/qbittorrent.json")).await;
}

#[tokio::test]
async fn sabnzbd() {
    identity(include_str!("fixtures/m2/sabnzbd.json")).await;
}

#[tokio::test]
async fn transmission() {
    identity(include_str!("fixtures/m2/transmission.json")).await;
}

#[tokio::test]
async fn pihole() {
    identity(include_str!("fixtures/m2/pihole.json")).await;
}

#[tokio::test]
async fn adguardhome() {
    identity(include_str!("fixtures/m2/adguardhome.json")).await;
}

#[tokio::test]
async fn portainer() {
    identity(include_str!("fixtures/m2/portainer.json")).await;
}

#[tokio::test]
async fn immich() {
    identity(include_str!("fixtures/m2/immich.json")).await;
}

#[tokio::test]
async fn catalog_private_rows_opaque_config_and_icon_fallback() {
    let mut site = Site::new().await;
    let local_id = "private-local-app";
    site.db
        .insert_application(local_id, "Private fixture", true)
        .await
        .unwrap();
    let db = OxdallDb::connect(&site.config.database).await.unwrap();
    site.app = web::router(site.config.clone(), db).unwrap();
    let home = site.get("/").await;
    site.cookie = home.1[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .into();
    site.csrf = home.1["x-csrf-token"].to_str().unwrap().into();
    let rows = site.post("/appload", json!({})).await;
    assert_eq!(rows.0, StatusCode::OK, "{}", rows.2);
    let rows = rows.json();
    let rows = rows.as_array().unwrap();
    let ids = rows
        .iter()
        .map(|app| app["appid"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(rows.len(), 702);
    assert_eq!(ids.len(), rows.len());
    assert!(ids.contains(local_id));
    let expected: Value = serde_json::from_str(include_str!("../resources/catalog.json")).unwrap();
    for row in expected.as_array().unwrap() {
        let actual = rows.iter().find(|r| r["appid"] == row["appid"]).unwrap();
        for (key, value) in row.as_object().unwrap() {
            assert_eq!(&actual[key], value);
        }
    }
    let vu = rows.iter().find(|app| app["class"] == "VuPlus").unwrap();
    assert_eq!(vu["appid"].as_str().unwrap().len(), 32);

    let legacy = rows
        .iter()
        .find(|a| a["enhanced"] == true && a["custom"].is_null() && a["appid"] != local_id)
        .unwrap();
    let legacy_id = legacy["appid"].as_str().unwrap();
    for appid in [legacy_id, local_id] {
        let item = site
            .db
            .insert_tile(
                "Local tile",
                "https://launcher.example",
                1,
                Some(appid),
                Some("opaque\0{broken"),
            )
            .await
            .unwrap();
        sqlx::query("UPDATE items SET description=CAST(X'FFFE0061' AS TEXT) WHERE id=?")
            .bind(item)
            .execute(&site.pool)
            .await
            .unwrap();
        let edit = site.get(&format!("/items/{item}/edit")).await;
        assert_eq!(edit.0, StatusCode::OK);
        assert!(edit.2.contains("Live stats are not yet implemented"));
        let response = site
            .post(
                &format!("/items/{item}"),
                json!({"title":"Renamed","config":{"enabled":true,"password":"ignore-this"}}),
            )
            .await;
        assert_eq!(response.0, StatusCode::SEE_OTHER);
        let stats = site.get(&format!("/get_stats/{item}")).await;
        assert_eq!(stats.0, StatusCode::OK);
        assert_eq!(stats.json(), serde_json::from_str::<Value>(INACTIVE).unwrap());
        let bytes: String = sqlx::query_scalar("SELECT HEX(description) FROM items WHERE id=?")
            .bind(item)
            .fetch_one(&site.pool)
            .await
            .unwrap();
        assert_eq!(bytes, "FFFE0061");
    }
    let import = site.post("/api/item", json!({"title":"Imported launcher","url":"https://launcher.example","appid":local_id,"description":"opaque\0{broken","tags":[0],"pinned":true})).await;
    assert_eq!(import.0, StatusCode::OK, "{}", import.2);
    let imported: String =
        sqlx::query_scalar("SELECT HEX(description) FROM items WHERE title='Imported launcher'")
            .fetch_one(&site.pool)
            .await
            .unwrap();
    assert_eq!(imported, "6F7061717565007B62726F6B656E");
    let private = site.post("/appload", json!({"app":local_id})).await.json();
    assert_eq!(private["name"], "Private fixture");

    let icon_url = legacy["icon_url"].as_str().unwrap();
    let fallback = site.get(icon_url).await;
    assert_eq!(fallback.0, StatusCode::OK);
    assert_eq!(fallback.1[header::CONTENT_TYPE], "image/svg+xml");
    assert_eq!(fallback.2, site.get(icon_url).await.2);
    let dir = site._root.path().join("www/icons");
    std::fs::create_dir_all(&dir).unwrap();
    let local = legacy["icon"].as_str().unwrap();
    let expected: &[u8] = if local.ends_with(".svg") {
        br#"<svg xmlns="http://www.w3.org/2000/svg"><circle cx="7" cy="7" r="3"/></svg>"#
    } else {
        b"GIF89a-synthetic-icon"
    };
    // Existing media is served through the same safe reader, with no writes to the volume.
    std::fs::write(dir.join(local), expected).unwrap();
    let response = site.get(icon_url).await;
    if local.ends_with(".svg") {
        assert!(response.2.contains("<circle"));
    } else {
        assert_eq!(response.2.as_bytes(), expected);
    }
    assert_eq!(std::fs::read(dir.join(local)).unwrap(), expected);
}

#[tokio::test]
async fn test_config_saved_credentials_are_origin_and_item_bound() {
    let site = Site::new().await;
    let fixture: Identity = serde_json::from_str(include_str!("fixtures/m2/seerr.json")).unwrap();
    let id = site
        .tile(&fixture.appid, "http://127.0.0.1:1", &fixture.settings)
        .await;
    let payload = json!({"appid":fixture.appid,"url":"http://127.0.0.1:2","item_id":id});
    assert_eq!(site.post("/test_config", payload).await.0, StatusCode::FORBIDDEN);
    let payload = json!({"appid":fixture.appid,"url":"http://127.0.0.1:1","item_id":id});
    sqlx::query("UPDATE items SET user_id=42 WHERE id=?")
        .bind(id)
        .execute(&site.pool)
        .await
        .unwrap();
    assert_eq!(site.post("/test_config", payload).await.0, StatusCode::FORBIDDEN);
    for url in [
        "http://169.254.169.254",
        "http://[::ffff:169.254.169.254]",
        "http://[fd00:ec2::254]",
        "http://[fe80::1]",
    ] {
        let payload = json!({"appid":fixture.appid,"url":url,"apikey":"fixture-key"});
        assert_eq!(
            site.post("/test_config", payload).await.0,
            StatusCode::FORBIDDEN,
            "{url}"
        );
    }
    for path in [
        "/view/../../etc/passwd",
        "/view/%2e%2e%2f%2e%2e%2fetc%2fpasswd",
        "/view/Unknown.config",
    ] {
        assert_eq!(site.get(path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn aggregate_body_budget_rejects_multiple_individually_small_replies() {
    let site = Site::new().await;
    let fixture: Identity = serde_json::from_str(include_str!("fixtures/m2/sonarr.json")).unwrap();
    let response = json!({"totalRecords":1,"padding":" ".repeat(1_100_000)});
    let steps = fixture
        .poll
        .iter()
        .map(|step| Exchange {
            response: response.clone(),
            ..step.clone()
        })
        .collect::<Vec<_>>();
    stats_case(
        &site,
        &fixture.appid,
        &fixture.settings,
        &steps,
        &BTreeMap::new(),
        "inactive",
    )
    .await;
}

#[tokio::test]
async fn connector_lan_scope_applies_to_ad_hoc_tests_and_saved_polls() {
    let fixture: Identity = serde_json::from_str(include_str!("fixtures/m2/seerr.json")).unwrap();
    let config = merge(&fixture.settings, &json!({"enabled":true}));
    for (profile, opt_in, allowed) in [(1, false, true), (2, false, false), (2, true, true)] {
        let site = Site::with_profile(opt_in, profile).await;
        let mock = Mock::start(if allowed { &fixture.test } else { &[] }).await;
        let dest = &mock.url;
        let result = site
            .post(
                "/test_config",
                json!({"appid":fixture.appid, "url":dest, "apikey":"fixture-key"}),
            )
            .await;
        assert_eq!(
            result.0,
            if allowed {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            }
        );
        mock.assert_consumed();

        let mock = Mock::start(if allowed { &fixture.poll } else { &[] }).await;
        let id = site
            .db
            .insert_tile(
                "Seerr",
                &mock.url,
                profile,
                Some(&fixture.appid),
                Some(&config.to_string()),
            )
            .await
            .unwrap();
        let stats = site.get(&format!("/get_stats/{id}")).await.json();
        assert_eq!(stats["pairs"].is_array(), allowed, "{stats}");
        mock.assert_consumed();
    }
}

#[tokio::test]
async fn test_config_cannot_reuse_only_a_saved_username_cross_origin() {
    let site = Site::new().await;
    let fixture: Identity = serde_json::from_str(include_str!("fixtures/m2/adguardhome.json")).unwrap();
    let id = site
        .tile(
            &fixture.appid,
            "http://127.0.0.1:1",
            &json!({"username":"fixture-user"}),
        )
        .await;
    let mock = Mock::start(&[]).await;
    let response = site
        .post(
            "/test_config",
            json!({
                "appid":fixture.appid, "url":mock.url, "item_id":id, "password":"new-password"
            }),
        )
        .await;
    assert_eq!(response.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn single_returns_only_pinned_catalog_metadata() {
    let site = Site::new().await;
    let fixture: Identity = serde_json::from_str(include_str!("fixtures/m2/seerr.json")).unwrap();
    let response = site.get(&format!("/single/{}", fixture.appid)).await;
    assert_eq!(response.0, StatusCode::OK);
    let response = response.json();
    assert_eq!(response["name"], fixture.name);
    assert!(response.get("appvalue").is_none());
    assert_eq!(
        site.get("/single/not-in-the-catalog").await.0,
        StatusCode::NOT_FOUND
    );
}
