//! Exercise the M1 browser and JSON boundaries with native SQLite volumes.
#![allow(clippy::unwrap_used)]

use std::{net::SocketAddr, path::PathBuf};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{HeaderMap, Request, StatusCode, header},
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use oxdall::{config::Config, data::OxdallDb, web};
use serde_json::{Value, json};
use sqlx::{SqlitePool, sqlite::SqliteConnectOptions};
use tower::ServiceExt as _;

const APP: &str = "3ebd4dd8afe6308e392ccf09e3516eee99a1e8df";
const UUID: &str = "d51555f2-d1aa-469b-8952-ed2e59b8ecc9";
const PASSWORD: &str = "sample-dashboard-password";

struct Fixture {
    dir: tempfile::TempDir,
    config: Config,
    db: OxdallDb,
    pool: SqlitePool,
}

impl Fixture {
    async fn new(extra: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("app.sqlite");
        let mut env = vec![("DB_DATABASE", db_path.to_str().unwrap())];
        env.extend_from_slice(extra);
        let config = Config::from_sources(dir.path(), dir.path().join(".env"), env).unwrap();
        let db = OxdallDb::connect(&config.database).await.unwrap();
        let pool = SqlitePool::connect_with(SqliteConnectOptions::new().filename(db_path))
            .await
            .unwrap();
        Self {
            dir,
            config,
            db,
            pool,
        }
    }
    fn router(&self) -> Router {
        web::router(self.config.clone(), self.db.clone()).unwrap()
    }
    fn www(&self) -> PathBuf {
        self.dir.path().join("www")
    }
    async fn protect(&self, user: i64, public: bool) {
        let hash = bcrypt::hash_with_salt(PASSWORD, 4, [33; 16])
            .unwrap()
            .format_for_version(bcrypt::Version::TwoY);
        sqlx::query("UPDATE users SET password=?,public_front=?,autologin=? WHERE id=?")
            .bind(hash)
            .bind(public)
            .bind(UUID)
            .bind(user)
            .execute(&self.pool)
            .await
            .unwrap();
    }
}

struct Reply(StatusCode, HeaderMap, String);
impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.2).unwrap()
    }
    fn cookie(&self, name: &str) -> String {
        self.1
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|v| v.starts_with(&format!("{name}=")))
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    }
    fn session(&self) -> Client {
        Client {
            cookie: self.cookie("heimdall_session"),
            csrf: self.1["x-csrf-token"].to_str().unwrap().into(),
        }
    }
}
struct Client {
    cookie: String,
    csrf: String,
}
impl Client {
    async fn json(&self, app: &Router, method: &str, path: &str, data: Value) -> Reply {
        call(
            app,
            method,
            path,
            &[
                ("cookie", &self.cookie),
                ("x-csrf-token", &self.csrf),
                ("content-type", "application/json"),
            ],
            &data.to_string(),
        )
        .await
    }
    async fn get(&self, app: &Router, path: &str) -> Reply {
        call(app, "GET", path, &[("cookie", &self.cookie)], "").await
    }
    async fn form(&self, app: &Router, path: &str, values: &[(&str, &str)]) -> Reply {
        let data = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("_token", &self.csrf)
            .extend_pairs(values)
            .finish();
        call(
            app,
            "POST",
            path,
            &[
                ("cookie", &self.cookie),
                ("content-type", "application/x-www-form-urlencoded"),
            ],
            &data,
        )
        .await
    }
}

async fn call(app: &Router, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Reply {
    request(app, method, path, headers, Body::from(body.to_owned()), None).await
}
async fn request(
    app: &Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Body,
    peer: Option<&str>,
) -> Reply {
    let mut req = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let mut req = req.body(body).unwrap();
    if let Some(peer) = peer {
        req.extensions_mut()
            .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
    }
    let resp = app.clone().oneshot(req).await.unwrap();
    let (meta, body) = resp.into_parts();
    let data = to_bytes(body, 3 * 1024 * 1024).await.unwrap();
    Reply(
        meta.status,
        meta.headers,
        String::from_utf8_lossy(&data).into_owned(),
    )
}

async fn get(app: &Router, path: &str) -> Reply {
    call(app, "GET", path, &[], "").await
}

#[tokio::test]
async fn routes_assets_and_cookie_scope_at_root_and_subpath() {
    for base in ["", "/heimdall"] {
        let url = format!("https://dashboard.test{base}");
        let fixture = Fixture::new(&[("APP_URL", &url)]).await;
        let app = fixture.router();
        let home = get(&app, if base.is_empty() { "/" } else { base }).await;
        assert_eq!(home.0, StatusCode::OK, "{}", home.2);
        assert!(home.2.contains(&format!("{base}/assets/app.css")), "{}", home.2);
        let cookie = home.1[header::SET_COOKIE].to_str().unwrap();
        for flag in ["HttpOnly", "SameSite=Lax", "Secure"] {
            assert!(cookie.contains(flag));
        }
        assert!(cookie.contains(&format!("Path={};", if base.is_empty() { "/" } else { base })));
        let script = get(&app, &format!("{base}/assets/app.js")).await;
        assert_eq!(script.0, StatusCode::OK);
        assert!(script.2.contains("X-CSRF-TOKEN"));
        let css = get(&app, &format!("{base}/assets/app.css")).await;
        assert!(css.2.contains(".fa-exclamation-triangle") && !css.2.contains("Font Awesome"));
        let client = home.session();
        assert_eq!(
            client
                .json(&app, "POST", &format!("{base}/tags"), json!({"title":"Test"}))
                .await
                .0,
            StatusCode::SEE_OTHER
        );
        assert_eq!(client.get(&app, &format!("{base}/tags")).await.0, StatusCode::OK);
        if !base.is_empty() {
            assert_eq!(get(&app, "/health").await.0, StatusCode::NOT_FOUND);
        }
    }
}

#[tokio::test]
async fn protected_profiles_public_boundary_login_remember_and_autologin() {
    let f = Fixture::new(&[]).await;
    f.protect(1, true).await;
    f.db.insert_tile(
        "Protected item",
        "https://example.test",
        1,
        Some(APP),
        Some("private-config"),
    )
    .await
    .unwrap();
    let app = f.router();
    assert_eq!(get(&app, "/").await.0, StatusCode::OK);
    let list = get(&app, "/search/items").await.json();
    assert_eq!(list["items"][0]["title"], "Protected item");
    assert!(!list.to_string().contains("private-config"));
    for path in [
        "/api/item",
        "/view/qBittorrent",
        "/settings",
        "/users",
        "/items",
        "/search",
    ] {
        assert_eq!(get(&app, path).await.0, StatusCode::FORBIDDEN, "{path}");
    }
    let anon = get(&app, "/login").await.session();
    for path in [
        "/appload",
        "/order",
        "/test_config",
        "/api/item",
        "/settings/clear/2",
        "/users",
        "/tag/add/0/1",
    ] {
        assert_eq!(
            anon.json(&app, "POST", path, json!({})).await.0,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    f.db.set_public_front(1, false).await.unwrap();
    assert_eq!(get(&app, "/").await.1[header::LOCATION], "/login");
    for path in ["/api/item", "/get_stats/1", "/search/items"] {
        assert_eq!(get(&app, path).await.0, StatusCode::UNAUTHORIZED, "{path}");
    }
    assert_eq!(get(&app, "/storage/icons/foo.svg").await.0, StatusCode::SEE_OTHER);
    assert_eq!(get(&app, "/assets/app.css").await.0, StatusCode::OK);
    assert_eq!(get(&app, "/health").await.0, StatusCode::OK);
    assert_eq!(
        anon.form(&app, "/login", &[("password", "bad")]).await.0,
        StatusCode::UNAUTHORIZED
    );
    let login = anon.form(&app, "/login", &[("password", PASSWORD)]).await;
    assert_eq!(login.0, StatusCode::SEE_OTHER);
    assert_ne!(login.cookie("heimdall_session"), anon.cookie);
    let remember = login.cookie("heimdall_remember");
    assert!(
        login
            .1
            .get_all(header::SET_COOKIE)
            .iter()
            .any(|v| v.to_str().unwrap().contains("Max-Age=34560000"))
    );
    let authenticated = call(&app, "GET", "/users", &[("cookie", &remember)], "").await;
    assert_eq!(authenticated.0, StatusCode::OK);
    let restored = authenticated.session();
    assert_eq!(
        restored.json(&app, "POST", "/logout", json!({})).await.0,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        call(&app, "GET", "/users", &[("cookie", &remember)], "").await.1[header::LOCATION],
        "/login"
    );
    for token in [
        "invalid",
        "00000000-0000-0000-0000-000000000000",
        "d51555f2-d1aa-469b-8952-ed2e59b8ecc0",
    ] {
        assert_eq!(
            get(&app, &format!("/autologin/{token}")).await.0,
            StatusCode::NOT_FOUND
        );
    }
    let auto = get(&app, &format!("/autologin/{UUID}")).await;
    assert_eq!(auto.0, StatusCode::SEE_OTHER);
    let cookie = auto.cookie("heimdall_session");
    assert_eq!(
        call(&app, "GET", "/users", &[("cookie", &cookie)], "").await.0,
        StatusCode::OK
    );
    let tampered = format!("{cookie}x");
    assert_eq!(
        call(&app, "GET", "/users", &[("cookie", &tampered)], "").await.1[header::LOCATION],
        "/login"
    );
}

#[tokio::test]
async fn passwordless_scope_user_crud_and_custom_js_guard() {
    let f = Fixture::new(&[]).await;
    let app = f.router();
    let admin = get(&app, "/").await.session();
    assert_eq!(
        admin
            .form(&app, "/settings/edit/11", &[("value", "window.modified=1")])
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        admin.form(&app, "/settings/clear/11", &[]).await.0,
        StatusCode::FORBIDDEN
    );
    f.db.set_setting_override(11, 1, Some("window.migrated=1"))
        .await
        .unwrap();
    f.db.set_setting_override(10, 1, Some(".tile {color: red}"))
        .await
        .unwrap();
    let home = admin.get(&app, "/").await.2;
    assert!(home.contains("/assets/custom.js") && home.contains("/assets/custom.css"));
    assert_eq!(admin.get(&app, "/assets/custom.js").await.2, "window.migrated=1");
    assert_eq!(
        admin.get(&app, "/assets/custom.css").await.2,
        ".tile {color: red}"
    );
    assert_eq!(
        admin.form(&app, "/settings/clear/10", &[]).await.0,
        StatusCode::SEE_OTHER
    );
    assert_eq!(f.db.effective_setting(10, 1).await.unwrap().as_deref(), Some(""));
    assert_eq!(
        admin
            .json(
                &app,
                "POST",
                "/users",
                json!({"username":"guest","email":"guest@example.test"})
            )
            .await
            .0,
        StatusCode::SEE_OTHER
    );
    let guest = f.db.user_by_name("guest").await.unwrap().unwrap();
    let owned =
        f.db.insert_tile("Guest tile", "https://example.test", guest.id, None, None)
            .await
            .unwrap();
    f.db.insert_tile("Admin tile", "https://example.test", 1, None, None)
        .await
        .unwrap();
    f.db.insert_tile("Shared tile", "https://example.test", 0, None, None)
        .await
        .unwrap();
    let switched = admin.form(&app, &format!("/userselect/{}", guest.id), &[]).await;
    let cookie = switched.cookie("heimdall_session");
    let other = call(&app, "GET", "/search/items", &[("cookie", &cookie)], "")
        .await
        .session_or(&cookie);
    let items = other.get(&app, "/search/items").await.2;
    assert!(
        items.contains("Guest tile") && items.contains("Shared tile") && !items.contains("Admin tile"),
        "{items}"
    );
    assert_eq!(other.get(&app, "/users").await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        other.json(&app, "POST", "/users", json!({})).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        admin
            .json(&app, "DELETE", &format!("/users/{}", guest.id), json!({}))
            .await
            .0,
        StatusCode::SEE_OTHER
    );
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM items WHERE id=?")
        .bind(owned)
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);

    let permitted = Fixture::new(&[("OXDALL_ALLOW_CUSTOM_JS", "true")]).await;
    let app = permitted.router();
    assert_eq!(
        get(&app, "/")
            .await
            .session()
            .form(&app, "/settings/edit/11", &[("value", "window.allowed=1")])
            .await
            .0,
        StatusCode::SEE_OTHER
    );
    assert_eq!(get(&app, "/assets/custom.js").await.2, "window.allowed=1");
}

impl Reply {
    fn session_or(&self, cookie: &str) -> Client {
        Client {
            cookie: cookie.into(),
            csrf: self.1["x-csrf-token"].to_str().unwrap().into(),
        }
    }
}

#[tokio::test]
async fn proxy_identity_and_roles_require_trusted_peer_and_host() {
    let f = Fixture::new(&[
        ("TRUSTED_PROXIES", "10.22.0.0/16,2001:4860::1"),
        ("TRUSTED_HOSTS", "dash.example.test"),
        ("AUTH_ROLES_HEADER", "x-fixture-role"),
        ("AUTH_ROLES_ENABLE", "true"),
    ])
    .await;
    f.protect(1, false).await;
    let id =
        f.db.insert_tile("Role-only tile", "https://example.test", 1, None, None)
            .await
            .unwrap();
    sqlx::query("UPDATE items SET role='operator' WHERE id=?")
        .bind(id)
        .execute(&f.pool)
        .await
        .unwrap();
    let app = f.router();
    let trusted = [
        ("host", "dash.example.test"),
        ("remote_user", "admin"),
        ("x-fixture-role", "read,operator"),
    ];
    let wrong_host = [
        ("host", "untrusted.example.test"),
        ("remote_user", "admin"),
        ("x-fixture-role", "operator"),
    ];
    for (peer, headers) in [
        ("198.51.100.1:8080", &trusted[..]),
        ("10.22.0.5:8080", &wrong_host[..]),
    ] {
        let resp = request(&app, "GET", "/search/items", headers, Body::empty(), Some(peer)).await;
        assert_eq!(resp.0, StatusCode::UNAUTHORIZED);
    }
    for peer in ["10.22.0.5:8080", "[2001:4860::1]:8080"] {
        let resp = request(&app, "GET", "/search/items", &trusted, Body::empty(), Some(peer)).await;
        assert!(resp.2.contains("Role-only tile"), "{}", resp.2);
    }
    let basic = format!("Basic {}", STANDARD.encode(format!("admin:{PASSWORD}")));
    let resp = call(
        &app,
        "GET",
        "/search/items",
        &[
            ("authorization", &basic),
            ("remote_user", "admin"),
            ("x-fixture-role", "operator"),
        ],
        "",
    )
    .await;
    assert_eq!(resp.0, StatusCode::OK);
    assert!(!resp.2.contains("Role-only tile"));
}

#[tokio::test]
async fn csrf_mutations_and_opaque_config() {
    let f = Fixture::new(&[]).await;
    let id =
        f.db.insert_tile(
            "Legacy",
            "https://example.test",
            1,
            Some(APP),
            Some("not {JSON}\0 legacy"),
        )
        .await
        .unwrap();
    let app = f.router();
    let client = get(&app, "/").await.session();
    for path in [
        "/order",
        "/appload",
        "/test_config",
        "/api/item",
        "/items/pintoggle/1/1/0",
        "/items/restore/1",
        "/settings/clear/2",
    ] {
        let reply = call(
            &app,
            "POST",
            path,
            &[("cookie", &client.cookie), ("content-type", "application/json")],
            "{}",
        )
        .await;
        assert_eq!(reply.0, StatusCode::FORBIDDEN, "{path}");
    }
    for path in [
        "/items/pintoggle/1/1/0",
        "/items/restore/1",
        "/tag/add/0/1",
        "/settings/clear/2",
    ] {
        assert_eq!(
            client.get(&app, path).await.0,
            StatusCode::METHOD_NOT_ALLOWED,
            "{path}"
        );
    }
    let bad_origin = call(
        &app,
        "POST",
        "/order",
        &[
            ("cookie", &client.cookie),
            ("x-csrf-token", &client.csrf),
            ("origin", "http://elsewhere.test"),
            ("content-type", "application/json"),
        ],
        "{\"order\":[0]}",
    )
    .await;
    assert_eq!(bad_origin.0, StatusCode::FORBIDDEN);
    assert_eq!(
        client
            .json(&app, "POST", "/order", json!({"order":[0,id]}))
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        client
            .json(&app, "POST", "/appload", json!({"app":APP,"item_id":id}))
            .await
            .json()["appvalue"],
        "not {JSON}\0 legacy"
    );
    assert_eq!(
        client
            .form(&app, &format!("/items/{id}"), &[("title", "Renamed")])
            .await
            .0,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        f.db.item(id).await.unwrap().unwrap().description.as_deref(),
        Some("not {JSON}\0 legacy")
    );
    sqlx::query("UPDATE items SET description=CAST(X'FFFE0061' AS TEXT) WHERE id=?")
        .bind(id)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(
        client
            .form(&app, &format!("/items/{id}"), &[("title", "Renamed again")])
            .await
            .0,
        StatusCode::SEE_OTHER
    );
    let unchanged: String = sqlx::query_scalar("SELECT HEX(description) FROM items WHERE id=?")
        .bind(id)
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(unchanged, "FFFE0061");
}

#[tokio::test]
async fn dashboard_tag_modes_pin_order_trash_and_restore() {
    let f = Fixture::new(&[]).await;
    let app = f.router();
    let client = get(&app, "/").await.session();
    assert_eq!(
        client.form(&app, "/tags", &[("title", "Work")]).await.0,
        StatusCode::SEE_OTHER
    );
    let tag =
        f.db.visible_items(1)
            .await
            .unwrap()
            .into_iter()
            .find(|i| i.title == "Work")
            .unwrap();
    assert_eq!(
        client
            .json(
                &app,
                "POST",
                "/items",
                json!({"title":"Tile","url":"https://example.test","tags":[tag.id]})
            )
            .await
            .0,
        StatusCode::SEE_OTHER
    );
    let tile =
        f.db.visible_items(1)
            .await
            .unwrap()
            .into_iter()
            .find(|i| i.title == "Tile")
            .unwrap();
    assert!(!client.get(&app, "/").await.2.contains("data-name=\"Tile\""));
    assert!(
        client
            .get(&app, "/tag/work")
            .await
            .2
            .contains("data-name=\"Tile\"")
    );
    for mode in ["tags", "categories"] {
        assert_eq!(
            client.form(&app, "/settings/edit/14", &[("value", mode)]).await.0,
            StatusCode::SEE_OTHER
        );
        assert!(
            client.get(&app, "/").await.2.contains("data-name=\"Tile\""),
            "{mode}"
        );
    }
    assert_eq!(
        client
            .json(
                &app,
                "POST",
                &format!("/items/pintoggle/{}/1/{}", tile.id, tag.id),
                json!({})
            )
            .await
            .0,
        StatusCode::OK
    );
    assert!(!f.db.item(tile.id).await.unwrap().unwrap().pinned);
    assert_eq!(
        client
            .json(&app, "DELETE", &format!("/items/{}", tile.id), json!({}))
            .await
            .0,
        StatusCode::SEE_OTHER
    );
    assert!(client.get(&app, "/items/trash").await.2.contains("Tile"));
    assert_eq!(
        client
            .form(&app, &format!("/items/restore/{}", tile.id), &[])
            .await
            .0,
        StatusCode::SEE_OTHER
    );
    assert!(f.db.item(tile.id).await.unwrap().is_some());
    assert_eq!(
        client
            .json(&app, "DELETE", &format!("/tags/{}", tag.id), json!({}))
            .await
            .0,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        client
            .form(&app, &format!("/tag/restore/{}", tag.id), &[])
            .await
            .0,
        StatusCode::SEE_OTHER
    );
}

#[tokio::test]
async fn search_config_launch_and_local_tile_ids() {
    let f = Fixture::new(&[]).await;
    std::fs::create_dir_all(f.www()).unwrap();
    std::fs::write(f.www().join("searchproviders.yaml"),"google: {name: Custom Google, url: 'https://google.test/search?locale=en', query: q}\ntiles: {name: Tiles}\n").unwrap();
    let mut ids = Vec::new();
    for (class, base) in [
        ("Whoogle", "https://whoogle.test/proxy/one"),
        ("Whoogle", "https://whoogle.test/proxy/two/"),
        ("Searx", "https://searx.test/base"),
        ("Jackett", "https://jackett.test/base"),
        ("NZBHydra", "https://nzb.test/base"),
    ] {
        let id = f.db.insert_tile(class, base, 1, None, None).await.unwrap();
        let class = format!("heimdall\\{class}\\{class}");
        sqlx::query("UPDATE items SET class=? WHERE id=?")
            .bind(class)
            .bind(id)
            .execute(&f.pool)
            .await
            .unwrap();
        ids.push((id, base));
    }
    let app = f.router();
    f.db.set_setting_override(3, 1, Some("1")).await.unwrap();
    f.db.set_setting_override(4, 1, Some(&ids[1].0.to_string()))
        .await
        .unwrap();
    let got = get(&app, "/search/items").await.json();
    assert_eq!(got["items"].as_array().unwrap().len(), 5);
    assert_eq!(got["fallback"]["provider"], ids[1].0.to_string());
    assert_eq!(
        get(&app, "/search?provider=google&q=a%26b").await.1[header::LOCATION],
        "https://google.test/search?locale=en&q=a%26b"
    );
    for ((id, base), expected) in ids.into_iter().zip([
        "https://whoogle.test/proxy/one/search?q=a+%26b",
        "https://whoogle.test/proxy/two/search?q=a+%26b",
        "https://searx.test/base/search?q=a+%26b",
        "https://jackett.test/base/UI/Dashboard#search=a%20%26b",
        "https://nzb.test/base/?category=All&query=a+%26b&mode=search",
    ]) {
        assert_eq!(
            get(&app, &format!("/search?provider={id}&q=a+%26b")).await.1[header::LOCATION],
            expected
        );
        assert_eq!(
            get(&app, &format!("/search?provider={id}&q=+")).await.1[header::LOCATION],
            base
        );
    }
}

#[tokio::test]
async fn import_export_schema_and_tag_round_trip() {
    let f = Fixture::new(&[]).await;
    let app = f.router();
    let client = get(&app, "/").await.session();
    let rows = json!([
        {"title":"First","url":"https://first.test","pinned":1,"pinned_order":10,"tags":["Home labs","Home labs"],"description":"invalid JSON unchanged"},
        {"title":"Second","url":"http://second.test","pinned":"0","tags":["Home labs"]},
        {"title":"Third","url":"https://third.test"}
    ]);
    assert_eq!(
        client.json(&app, "POST", "/api/item", rows).await.json(),
        json!({"status":"OK"})
    );
    assert_eq!(
        f.db.visible_items(1)
            .await
            .unwrap()
            .iter()
            .filter(|i| i.title == "Home labs")
            .count(),
        1
    );
    let exported = client.get(&app, "/api/item").await;
    assert_eq!(
        exported.1[header::CONTENT_DISPOSITION],
        "attachment; filename=\"HeimdallExport.json\""
    );
    let data = exported.json();
    let items = data.as_array().unwrap();
    let first = items.iter().find(|e| e["title"] == "First").unwrap();
    assert_eq!(first["tags"], json!(["Home labs"]));
    assert_eq!(first["pinned_order"], 10);
    assert_eq!(first["description"], "invalid JSON unchanged");
    let third =
        f.db.visible_items(1)
            .await
            .unwrap()
            .into_iter()
            .find(|i| i.title == "Third")
            .unwrap();
    assert_eq!(f.db.item_tags(third.id).await.unwrap()[0].tag_id, 0);
    for bad in [
        json!({"title":"Injected","url":"javascript:alert(1)"}),
        json!({"title":"Wrong","url":"https://example.test","tags":[2]}),
        json!({"url":"https://example.test"}),
    ] {
        assert_eq!(
            client.json(&app, "POST", "/api/item", bad).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    let fresh = Fixture::new(&[]).await;
    let restored = fresh.router();
    assert_eq!(
        get(&restored, "/")
            .await
            .session()
            .json(&restored, "POST", "/api/item", data.clone())
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(get(&restored, "/api/item").await.json(), data);
}

#[tokio::test]
async fn svg_upload_legacy_serving_background_and_blocked_lookups() {
    let f = Fixture::new(&[("ALLOW_INTERNAL_REQUESTS", "true")]).await;
    let malicious = r#"<svg xmlns="http://www.w3.org/2000/svg" onload="bad()"><script>bad()</script><rect width="8" height="9"/></svg>"#;
    std::fs::create_dir_all(f.www().join("icons")).unwrap();
    std::fs::write(f.www().join("icons/legacy.SVG"), malicious).unwrap();
    let app = f.router();
    let legacy = get(&app, "/storage/supportedapps/legacy.SVG").await;
    assert_eq!(legacy.0, StatusCode::OK);
    assert_eq!(
        legacy.1[header::CONTENT_SECURITY_POLICY],
        "sandbox; default-src 'none'"
    );
    assert_eq!(legacy.1[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert!(legacy.2.contains("<rect") && !legacy.2.contains("bad()"));
    assert_eq!(
        std::fs::read_to_string(f.www().join("icons/legacy.SVG")).unwrap(),
        malicious
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(f.www().join("icons/legacy.SVG"), f.www().join("escape.svg")).unwrap();
        std::os::unix::fs::symlink("../escape.svg", f.www().join("icons/escape.svg")).unwrap();
        assert_eq!(
            get(&app, "/storage/icons/escape.svg").await.0,
            StatusCode::NOT_FOUND
        );
    }
    let client = get(&app, "/").await.session();
    let upload = format!(
        "--bound\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nUploaded\r\n--bound\r\nContent-Disposition: form-data; name=\"url\"\r\n\r\nhttps://example.test\r\n--bound\r\nContent-Disposition: form-data; name=\"file\"; filename=\"icon.png\"\r\nContent-Type: image/png\r\n\r\n{malicious}\r\n--bound--\r\n"
    );
    let headers = [
        ("content-type", "multipart/form-data; boundary=bound"),
        ("cookie", &client.cookie),
        ("x-csrf-token", &client.csrf),
    ];
    assert_eq!(
        call(&app, "POST", "/items", &headers, &upload).await.0,
        StatusCode::SEE_OTHER
    );
    let icon =
        f.db.visible_items(1)
            .await
            .unwrap()
            .into_iter()
            .find(|i| i.title == "Uploaded")
            .unwrap()
            .icon
            .unwrap();
    assert!(icon.ends_with(".svg"));
    assert!(
        !std::fs::read_to_string(f.www().join(icon))
            .unwrap()
            .contains("bad()")
    );
    assert_eq!(
        call(&app, "POST", "/settings/edit/2", &headers, &upload).await.0,
        StatusCode::BAD_REQUEST
    );
    let seed = "'</script><script>abc";
    f.db.set_setting_override(12, 1, Some("1")).await.unwrap();
    f.db.set_setting_override(13, 1, Some(seed)).await.unwrap();
    let page = get(&app, "/").await.2;
    assert!(page.contains("/background/geometric.svg?seed=%27%3C%2Fscript%3E"));
    assert!(!page.contains(seed));
    let bg = get(&app, "/background/geometric.svg?seed=foo").await;
    assert_eq!(bg.1[header::CONTENT_TYPE], "image/svg+xml");
    assert_eq!(bg.2, get(&app, "/background/geometric.svg?seed=foo").await.2);
    assert_ne!(bg.2, get(&app, "/background/geometric.svg?seed=bar").await.2);
    for address in [
        "169.254.169.254",
        "[fd00:ec2::254]",
        "[fe80::1]",
        "[::ffff:169.254.0.1]",
    ] {
        let url = URL_SAFE_NO_PAD.encode(format!("http://{address}/"));
        assert_eq!(
            get(&app, &format!("/items/websitelookup/{url}")).await.0,
            StatusCode::FORBIDDEN
        );
    }
    let invalid = URL_SAFE_NO_PAD.encode("ftp://example.test/");
    assert_eq!(
        get(&app, &format!("/items/websitelookup/{invalid}")).await.0,
        StatusCode::BAD_REQUEST
    );
    for _ in 0..5 {
        assert_eq!(
            get(&app, "/items/websitelookup/!!!").await.0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        get(&app, "/items/websitelookup/!!!").await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn role_mode_scopes_labelled_and_unlabelled_items() {
    for enabled in ["false", "true"] {
        let f = Fixture::new(&[
            ("AUTH_ROLES_ENABLE", enabled),
            ("TRUSTED_PROXIES", "10.0.0.2"),
            ("TRUSTED_HOSTS", "dash.example.test"),
        ])
        .await;
        let labelled =
            f.db.insert_tile("Labelled tile", "https://example.test", 0, None, None)
                .await
                .unwrap();
        let unlabelled =
            f.db.insert_tile("Unlabelled tile", "https://example.test", 1, None, None)
                .await
                .unwrap();
        sqlx::query("UPDATE items SET role='operator', pinned=1 WHERE id=?")
            .bind(labelled)
            .execute(&f.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE items SET pinned=1 WHERE id=?")
            .bind(unlabelled)
            .execute(&f.pool)
            .await
            .unwrap();
        let app = f.router();
        let host = [("host", "dash.example.test")];
        let roles = [host[0], ("remote-groups", "operator")];
        for (peer, headers, matches_role) in [
            ("10.0.0.2:1", &host[..], false),
            ("10.0.0.3:1", &roles[..], false),
            ("10.0.0.2:1", &roles[..], true),
        ] {
            let see_labelled = enabled == "false" || matches_role;
            for path in ["/search/items", "/"] {
                let response = request(&app, "GET", path, headers, Body::empty(), Some(peer)).await;
                assert_eq!(response.0, StatusCode::OK);
                assert_eq!(response.2.contains("Labelled tile"), see_labelled, "{path}");
                assert_eq!(
                    response.2.contains("Unlabelled tile"),
                    enabled == "false",
                    "{path}"
                );
            }
            let edit = request(
                &app,
                "GET",
                &format!("/items/{labelled}/edit"),
                headers,
                Body::empty(),
                Some(peer),
            )
            .await;
            assert_eq!(
                edit.0,
                if see_labelled {
                    StatusCode::OK
                } else {
                    StatusCode::NOT_FOUND
                }
            );
        }
    }
}

#[tokio::test]
async fn unknown_trusted_proxy_user_never_falls_back() {
    let f = Fixture::new(&[
        ("TRUSTED_PROXIES", "10.0.0.2"),
        ("TRUSTED_HOSTS", "dash.example.test"),
    ])
    .await;
    let app = f.router();
    let session = get(&app, "/").await.session();
    let host = ("host", "dash.example.test");
    let unknown = ("remote_user", "unknown");
    let cookie = ("cookie", session.cookie.as_str());
    for (headers, expected) in [
        (&[host, unknown][..], StatusCode::FORBIDDEN),
        (&[host, unknown, cookie][..], StatusCode::FORBIDDEN),
        (&[host, cookie][..], StatusCode::OK),
    ] {
        let response = request(
            &app,
            "GET",
            "/search/items",
            headers,
            Body::empty(),
            Some("10.0.0.2:1"),
        )
        .await;
        assert_eq!(response.0, expected);
    }
}

#[tokio::test]
async fn profile_basic_counts_failures_but_not_successes_per_peer_and_user() {
    let fixture = Fixture::new(&[]).await;
    fixture.protect(1, false).await;
    let app = fixture.router();
    let good = format!("Basic {}", STANDARD.encode(format!("admin:{PASSWORD}")));
    let bad = format!("Basic {}", STANDARD.encode("admin:incorrect"));
    let other = format!("Basic {}", STANDARD.encode("another:incorrect"));
    for (peer, credential, status) in std::iter::repeat_n(("10.0.0.2:1", &good, StatusCode::OK), 12)
        .chain(std::iter::repeat_n(
            ("10.0.0.2:1", &bad, StatusCode::UNAUTHORIZED),
            10,
        ))
        .chain([
            ("10.0.0.2:2", &bad, StatusCode::TOO_MANY_REQUESTS),
            ("10.0.0.2:1", &other, StatusCode::UNAUTHORIZED),
            ("10.0.0.3:1", &bad, StatusCode::UNAUTHORIZED),
        ])
    {
        let response = request(
            &app,
            "GET",
            "/search/items",
            &[("authorization", credential)],
            Body::empty(),
            Some(peer),
        )
        .await;
        assert_eq!(response.0, status);
    }
}

#[tokio::test]
async fn saved_locale_overrides_accept_language_then_falls_back() {
    let f = Fixture::new(&[]).await;
    let app = f.router();
    f.db.set_setting_override(5, 1, Some("nl")).await.unwrap();
    let response = call(&app, "GET", "/", &[("accept-language", "de")], "").await;
    assert!(response.2.contains(r#"<html lang="nl">"#), "{}", response.2);
    assert!(
        response.2.contains(r#"<nav aria-label="Home-dashboard">"#),
        "{}",
        response.2
    );
    f.db.set_setting_override(5, 1, None).await.unwrap();
    let response = call(&app, "GET", "/", &[("accept-language", "de-AT")], "").await;
    assert!(response.2.contains(r#"<html lang="de">"#));
    assert!(
        response.2.contains(r#"<nav aria-label="Home Dashboard">"#),
        "{}",
        response.2
    );
    let response = get(&app, "/").await;
    assert!(response.2.contains(r#"<html lang="en">"#));
    assert!(
        response.2.contains(r#"<nav aria-label="Home dashboard">"#),
        "{}",
        response.2
    );
}

#[tokio::test]
async fn invalid_ajax_tag_does_not_change_pin_state() {
    let f = Fixture::new(&[]).await;
    let id =
        f.db.insert_tile("Tile", "https://example.test", 1, None, None)
            .await
            .unwrap();
    let app = f.router();
    let client = get(&app, "/").await.session();
    for tag in [id, 9999] {
        assert_eq!(
            client
                .form(&app, &format!("/items/pintoggle/{id}/1/{tag}"), &[])
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert!(!f.db.item(id).await.unwrap().unwrap().pinned);
    }
}

#[tokio::test]
async fn secure_cookies_trust_only_a_single_https_proto_from_the_direct_proxy() {
    let f = Fixture::new(&[("TRUSTED_PROXIES", "10.0.0.2")]).await;
    f.protect(1, false).await;
    let app = f.router();
    for (peer, headers, secure) in [
        ("10.0.0.2:1", &[("x-forwarded-proto", "https")][..], true),
        ("10.0.0.3:1", &[("x-forwarded-proto", "https")][..], false),
        ("10.0.0.2:1", &[("x-forwarded-proto", "http,https")][..], false),
        (
            "10.0.0.2:1",
            &[("x-forwarded-proto", "http"), ("x-forwarded-proto", "https")][..],
            false,
        ),
    ] {
        let response = request(
            &app,
            "GET",
            &format!("/autologin/{UUID}"),
            headers,
            Body::empty(),
            Some(peer),
        )
        .await;
        let cookies: Vec<_> = response.1.get_all(header::SET_COOKIE).iter().collect();
        assert_eq!(cookies.len(), 2);
        for cookie in cookies {
            assert_eq!(cookie.to_str().unwrap().contains("; Secure"), secure);
        }
    }
}
