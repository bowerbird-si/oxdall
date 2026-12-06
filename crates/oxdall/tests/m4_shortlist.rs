//! Shortlist request, authentication and escaped tile contracts through the dashboard routes.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    collections::{BTreeMap, VecDeque},
    io::Write as _,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use futures_util::{SinkExt, StreamExt};
use oxdall::{config::Config, data::OxdallDb, web};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{SqlitePool, sqlite::SqliteConnectOptions};
use tokio::{io::AsyncWriteExt as _, net::TcpListener, task::JoinHandle};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request as Upgrade, Response as Upgraded},
        protocol::frame::{
            Frame,
            coding::{Data as FrameData, OpCode},
        },
    },
};
use tower::ServiceExt as _;

const CORE: &str = "a1e408cd7144157cd6400993af4f68046bf77fd5";
const SCALE: &str = "03eeace210850159a5e9d11ffe1f8923bc2f876b";
const UNIFI: &str = "8cdba423d7bb49fad21662247750cd715f08cdc5";
const DELUGE: &str = "bc28bfa49a73fd2384cbecd6572ea72d0166aa28";
const PROXMOX: &str = "391f2b7f3fe853e1ea09723eeafc354fa291ab48";
const MAX_BODY: usize = 2 * 1024 * 1024;
const DORMANT: &str = r#"{"status":"inactive","html":""}"#;

struct Site {
    _root: tempfile::TempDir,
    db: OxdallDb,
    router: Router,
    cookie: String,
    csrf: String,
}

struct Reply(StatusCode, HeaderMap, String);

async fn route(router: &Router, req: Request) -> Reply {
    let (meta, data) = router.clone().oneshot(req).await.unwrap().into_parts();
    let data = to_bytes(data, 3 * 1024 * 1024).await.unwrap();
    Reply(
        meta.status,
        meta.headers,
        String::from_utf8_lossy(&data).into_owned(),
    )
}

fn cookie(reply: &Reply) -> String {
    reply.1[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .into()
}

impl Site {
    async fn new() -> Self {
        Self::profile(1).await
    }

    async fn profile(profile: i64) -> Self {
        let root = tempfile::tempdir().unwrap();
        let db_path = root.path().join("heimdall.sqlite");
        let config = Config::from_sources(
            root.path(),
            root.path().join(".env"),
            [
                ("DB_DATABASE", db_path.to_str().unwrap()),
                ("ALLOW_INTERNAL_REQUESTS", "false"),
            ],
        )
        .unwrap();
        let db = OxdallDb::connect(&config.database).await.unwrap();
        let router = web::router(config, db.clone()).unwrap();
        let mut home = route(&router, Request::builder().uri("/").body(Body::empty()).unwrap()).await;
        if profile != 1 {
            let pool = SqlitePool::connect_with(SqliteConnectOptions::new().filename(db_path))
                .await
                .unwrap();
            sqlx::query("INSERT INTO users (id, username, email) VALUES (?, 'editor', 'fixture')")
                .bind(profile)
                .execute(&pool)
                .await
                .unwrap();
            let selected = route(
                &router,
                Request::builder()
                    .method("POST")
                    .uri(format!("/userselect/{profile}"))
                    .header(header::COOKIE, cookie(&home))
                    .header("x-csrf-token", &home.1["x-csrf-token"])
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(selected.0, StatusCode::SEE_OTHER);
            let session = cookie(&selected);
            home = route(
                &router,
                Request::builder()
                    .uri("/")
                    .header(header::COOKIE, &session)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            home.1.insert(header::SET_COOKIE, session.parse().unwrap());
        }
        let csrf = home.1["x-csrf-token"].to_str().unwrap().into();
        Self {
            _root: root,
            db,
            router,
            cookie: cookie(&home),
            csrf,
        }
    }

    async fn get(&self, path: &str) -> Reply {
        route(
            &self.router,
            Request::builder()
                .uri(path)
                .header(header::COOKIE, &self.cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
    }

    async fn test(&self, appid: &str, url: &str, id: Option<i64>, config: &Value) -> Reply {
        let mut body = config.clone();
        body["appid"] = json!(appid);
        body["url"] = json!(url);
        body["item_id"] = json!(id);
        route(
            &self.router,
            Request::builder()
                .method("POST")
                .uri("/test_config")
                .header(header::COOKIE, &self.cookie)
                .header("x-csrf-token", &self.csrf)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
    }

    async fn tile(&self, appid: &str, url: &str, config: &Value) -> i64 {
        let mut config = config.clone();
        config["enabled"] = json!("1");
        self.db
            .insert_tile(
                "<script>fixture</script>",
                url,
                1,
                Some(appid),
                Some(&config.to_string()),
            )
            .await
            .unwrap()
    }

    async fn verify(&self, fixture: &Fixture, test: &str, poll: &str) {
        let view = self.get(&format!("/view/{}.config", fixture.name)).await;
        assert_eq!(view.0, StatusCode::OK);
        let id = self.tile(&fixture.appid, test, &fixture.config).await;
        let reply = self.test(&fixture.appid, test, Some(id), &json!({})).await;
        assert_eq!(reply.0, StatusCode::OK, "{}", reply.2);
        let id = self.tile(&fixture.appid, poll, &fixture.config).await;
        let reply = self.get(&format!("/get_stats/{id}")).await;
        assert_eq!(reply.0, StatusCode::OK, "{}", reply.2);
        let stats: Value = serde_json::from_str(&reply.2).unwrap();
        assert_eq!(stats["status"], fixture.status, "{stats}");
        let html = stats["html"].as_str().unwrap();
        assert!(!html.contains("<script>"), "{html}");
        assert!(html.contains("&lt;script&gt;fixture&lt;/script&gt;"), "{html}");
        for (label, value) in &fixture.labels {
            assert!(
                html.contains(&format!(">{label}</span> <strong>{value}</strong>")),
                "{html}"
            );
        }
    }
}

#[derive(Clone, Deserialize)]
struct Exchange {
    path: String,
    response: Value,
    #[serde(default)]
    query: BTreeMap<String, String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    reply_headers: BTreeMap<String, String>,
    method: Option<String>,
    body: Option<Value>,
    status: Option<u16>,
    #[serde(default)]
    gzip: bool,
    repeat: Option<usize>,
}

#[derive(Deserialize)]
struct Fixture {
    name: String,
    appid: String,
    config: Value,
    test: Vec<Exchange>,
    poll: Vec<Exchange>,
    status: String,
    labels: BTreeMap<String, String>,
}

struct Mock {
    url: String,
    steps: Arc<Mutex<VecDeque<Exchange>>>,
    task: JoinHandle<()>,
}
impl Mock {
    async fn start(steps: &[Exchange]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let steps = Arc::new(Mutex::new(VecDeque::from(steps.to_vec())));
        let router = Router::new().fallback(exchange).with_state(steps.clone());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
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

async fn exchange(State(steps): State<Arc<Mutex<VecDeque<Exchange>>>>, req: Request) -> Response {
    let step = steps.lock().unwrap().pop_front().expect("unexpected request");
    let (parts, body) = req.into_parts();
    assert_eq!(parts.uri.path(), step.path);
    assert_eq!(parts.method.as_str(), step.method.as_deref().unwrap_or("GET"));
    let query = url::form_urlencoded::parse(parts.uri.query().unwrap_or_default().as_bytes())
        .into_owned()
        .collect::<BTreeMap<_, _>>();
    assert_eq!(query, step.query);
    for (name, value) in step.headers {
        assert_eq!(parts.headers[name.as_str()], value, "{name}");
    }
    let bytes = to_bytes(body, 64 * 1024).await.unwrap();
    if let Some(mut expected) = step.body {
        let mut actual: Value = serde_json::from_slice(&bytes).unwrap();
        if expected["token"] == "any-totp" {
            let token = actual.as_object_mut().unwrap().remove("token").unwrap();
            let token = token.as_str().unwrap();
            assert!(token.len() == 6 && token.bytes().all(|b| b.is_ascii_digit()));
            expected.as_object_mut().unwrap().remove("token");
        }
        assert_eq!(actual, expected);
    } else {
        assert!(bytes.is_empty());
    }
    let mut res = Response::builder().status(step.status.unwrap_or(200));
    for (name, value) in step.reply_headers {
        res = res.header(name, value);
    }
    let data = step
        .response
        .as_str()
        .map_or_else(|| step.response.to_string(), str::to_owned)
        .repeat(step.repeat.unwrap_or(1));
    let bytes = if step.gzip {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(data.as_bytes()).unwrap();
        res = res.header(header::CONTENT_ENCODING, "gzip");
        encoder.finish().unwrap()
    } else {
        data.into_bytes()
    };
    res.body(Body::from(bytes)).unwrap()
}

async fn identity(text: &str) {
    let fixture: Fixture = serde_json::from_str(text).unwrap();
    let site = Site::new().await;
    let test = Mock::start(&fixture.test).await;
    let poll = Mock::start(&fixture.poll).await;
    site.verify(&fixture, &test.url, &poll.url).await;
    test.assert_consumed();
    poll.assert_consumed();
}

async fn ws_mock(calls: Vec<(&'static str, Value, Value)>) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        ws_exchange(tcp, "/api/current", calls).await;
    });
    (url, task)
}

// Keep the upgrade open without completing a message. The same listener can
// then serve REST requests while the upgrade stalls or is rejected by the client.
async fn ws_rest_mock(steps: &[Exchange], partial: Vec<u8>) -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let steps = Arc::new(Mutex::new(VecDeque::from(steps.to_vec())));
    let router = Router::new().fallback(exchange).with_state(steps.clone());
    let task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = accept_hdr_async(tcp, |req: &Upgrade, res: Upgraded| {
            assert_eq!(req.uri().path(), "/api/current");
            Ok(res)
        })
        .await
        .unwrap();
        let msg = ws.next().await.unwrap().unwrap();
        let login: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
        assert_eq!(login["method"], "auth.login_with_api_key");
        ws.get_mut().write_all(&partial).await.unwrap();
        axum::serve(listener, router).await.unwrap();
        drop(ws);
    });
    Mock { url, steps, task }
}

#[tokio::test]
async fn truenas_fragmented_wire_budget_stops_before_message_assembly() {
    // All payloads together fit Tungstenite's message-size limit, but the
    // upgrade and frame headers take the wire byte count over the poll limit.
    let mut partial = Vec::new();
    let mut remaining = MAX_BODY - 512;
    let mut opcode = FrameData::Text;
    while remaining > 0 {
        let size = remaining.min(8192);
        Frame::message(vec![b'x'; size], OpCode::Data(opcode), false)
            .format(&mut partial)
            .unwrap();
        remaining -= size;
        opcode = FrameData::Continue;
    }
    assert!(partial.len() > MAX_BODY);
    let ping = serde_json::from_value(json!({"path":"/api/v2.0/core/ping","response":"pong"})).unwrap();
    let mock = ws_rest_mock(&[ping], partial).await;
    let site = Site::new().await;
    let reply = tokio::time::timeout(
        Duration::from_secs(4),
        site.test(SCALE, &mock.url, None, &json!({"apikey":"key"})),
    )
    .await
    .expect("wire budget must reject the unfinished message before the WebSocket timeout");
    assert_eq!(reply.0, StatusCode::BAD_GATEWAY);
    assert_eq!(mock.steps.lock().unwrap().len(), 1, "must not attempt REST");
}

#[tokio::test]
async fn truenas_incomplete_frame_bytes_remain_charged_after_timeout() {
    async fn poll(partial_size: usize, rest_fits: bool) {
        let mut partial = Vec::new();
        Frame::message(vec![b'x'; 1024 * 1024], OpCode::Data(FrameData::Text), true)
            .format(&mut partial)
            .unwrap();
        partial.truncate(partial_size);
        let steps = [
            serde_json::from_value(json!({
                "path":"/api/v2.0/system/info",
                "response":{"uptime_seconds":90061,"padding":"x".repeat(1_500_000)}
            }))
            .unwrap(),
            serde_json::from_value(json!({"path":"/api/v2.0/alert/list","response":[]})).unwrap(),
        ];
        let mock = ws_rest_mock(&steps, partial).await;
        let site = Site::new().await;
        let id = site.tile(SCALE, &mock.url, &json!({"apikey":"key"})).await;
        let reply = site.get(&format!("/get_stats/{id}")).await;
        if rest_fits {
            assert!(reply.2.contains("1d 1:01"), "{}", reply.2);
            mock.assert_consumed();
        } else {
            assert_eq!(reply.2, DORMANT);
            let remaining = mock.steps.lock().unwrap();
            assert_eq!(remaining.len(), 1);
            assert_eq!(remaining[0].path, "/api/v2.0/alert/list");
        }
    }
    tokio::join!(poll(256 * 1024, true), poll(768 * 1024, false));
}

async fn ws_exchange(
    stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    path: &str,
    calls: Vec<(&str, Value, Value)>,
) {
    let mut ws = accept_hdr_async(stream, |req: &Upgrade, res: Upgraded| {
        assert_eq!(req.uri().path(), path);
        Ok(res)
    })
    .await
    .unwrap();
    for (i, (method, params, value)) in calls.into_iter().enumerate() {
        let msg = ws.next().await.unwrap().unwrap();
        let id = i + 1;
        assert_eq!(
            serde_json::from_str::<Value>(msg.to_text().unwrap()).unwrap(),
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        );
        ws.send(Message::Text(
            json!({"jsonrpc":"2.0","id":id,"result":value}).to_string().into(),
        ))
        .await
        .unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn truenas_wss_requires_trust_or_explicit_tls_opt_out() {
    use rcgen::CertifiedKey;
    use rustls::pki_types::PrivatePkcs8KeyDer;

    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
        )
        .unwrap();
    let accept = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://localhost:{}", listener.local_addr().unwrap().port());
    let task = tokio::spawn(async move {
        // Verification fails before an upgrade can send the API key. Both
        // fixed WS paths must also fail under the same verification policy.
        for _ in 0..2 {
            let (tcp, _) = listener.accept().await.unwrap();
            assert!(accept.accept(tcp).await.is_err());
        }
        let (tcp, _) = listener.accept().await.unwrap();
        let tls = accept.accept(tcp).await.unwrap();
        ws_exchange(
            tls,
            "/api/current",
            vec![
                ("auth.login_with_api_key", json!(["key"]), json!(true)),
                ("core.ping", json!([]), json!("pong")),
            ],
        )
        .await;
    });
    let site = Site::new().await;
    let mut config = json!({"api_mode":"websocket","apikey":"key"});
    assert_eq!(
        site.test(SCALE, &url, None, &config).await.0,
        StatusCode::BAD_GATEWAY
    );
    config["ignore_tls"] = json!(true);
    assert_eq!(site.test(SCALE, &url, None, &config).await.0, StatusCode::OK);
    task.await.unwrap();
}

#[tokio::test]
async fn truenasscale() {
    let site = Site::new().await;
    let fixture: Fixture = serde_json::from_str(include_str!("fixtures/m4/truenasscale.json")).unwrap();
    let params = json!([{"mechanism":"API_KEY_PLAIN","username":"fixture","api_key":"key","login_options":{"user_info":false}}]);
    let (test, first) = ws_mock(vec![
        (
            "auth.login_ex",
            params.clone(),
            json!({"response_type":"SUCCESS"}),
        ),
        ("core.ping", json!([]), json!("pong")),
    ])
    .await;
    let (poll, second) = ws_mock(vec![
        ("auth.login_ex", params, json!({"response_type":"SUCCESS"})),
        ("system.info", json!([]), json!({"uptime_seconds":90061})),
        (
            "alert.list",
            json!([]),
            json!([{"dismissed":false,"level":"WARNING"},{"dismissed":false,"level":"INFO"}]),
        ),
    ])
    .await;
    site.verify(&fixture, &test, &poll).await;
    first.await.unwrap();
    second.await.unwrap();
}

#[tokio::test]
async fn truenas_websocket_blocks_metadata_and_private_addresses() {
    for profile in [1, 2] {
        let site = Site::profile(profile).await;
        let mut candidates = vec!["http://169.254.169.254", "http://[fd00:ec2::254]"];
        if profile == 2 {
            candidates.extend(["http://127.0.0.1:9", "http://192.168.10.5", "http://[::1]:9"]);
        }
        for url in candidates {
            let reply = site
                .test(CORE, url, None, &json!({"api_mode":"websocket","apikey":"key"}))
                .await;
            assert_eq!(reply.0, StatusCode::FORBIDDEN, "{url}");
        }
    }
}

#[tokio::test]
async fn truenas_websocket_enforces_frame_and_aggregate_limits() {
    let site = Site::new().await;
    let (url, task) = ws_mock(vec![(
        "auth.login_with_api_key",
        json!(["key"]),
        json!("x".repeat(2 * 1024 * 1024)),
    )])
    .await;
    let reply = site
        .test(CORE, &url, None, &json!({"api_mode":"websocket","apikey":"key"}))
        .await;
    assert_eq!(reply.0, StatusCode::BAD_GATEWAY);
    task.await.unwrap();

    let (url, task) = ws_mock(vec![
        ("auth.login_with_api_key", json!(["key"]), json!(true)),
        (
            "system.info",
            json!([]),
            json!({"uptime_seconds":90061,"large":"x".repeat(1_100_000)}),
        ),
        (
            "alert.list",
            json!([]),
            json!([{"dismissed":false,"name":"x".repeat(1_100_000)}]),
        ),
    ])
    .await;
    let id = site
        .tile(SCALE, &url, &json!({"api_mode":"websocket","apikey":"key"}))
        .await;
    assert_eq!(site.get(&format!("/get_stats/{id}")).await.2, DORMANT);
    task.await.unwrap();
}

#[tokio::test]
async fn truenas_websocket_does_not_follow_redirects() {
    let site = Site::new().await;
    let mock = Mock::start(&[serde_json::from_value(json!({
        "path":"/api/current","status":302,"response":"","reply_headers":{"location":"http://127.0.0.1:9/websocket"}
    })).unwrap()]).await;
    assert_eq!(
        site.test(SCALE, &mock.url, None, &json!({"apikey":"key"}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    mock.assert_consumed();
}

#[tokio::test]
async fn proxmox_fanout_caps_and_skips_unsafe_segments() {
    let fixture: Fixture = serde_json::from_str(include_str!("fixtures/m4/proxmox.json")).unwrap();
    let site = Site::new().await;
    let mut steps = fixture.poll;
    let mut nodes = vec![
        json!({"node":"../etc"}),
        json!({"node":"a/b"}),
        json!({"node":"a?b"}),
        json!({"node":"."}),
        json!({"node":"%2f"}),
        json!({"node":"node0"}),
    ];
    nodes.extend((0..30).map(|i| json!({"node":format!("node{i}")})));
    steps[0].response = json!({"data": nodes});
    let mut expected = vec![steps.remove(0)];
    for step in steps {
        for i in 0..16 {
            let mut request = step.clone();
            request.path = request.path.replace("/node1/", &format!("/node{i}/"));
            expected.push(request);
        }
    }
    let mock = Mock::start(&expected).await;
    let id = site.tile(PROXMOX, &mock.url, &fixture.config).await;
    let reply = site.get(&format!("/get_stats/{id}")).await;
    assert!(reply.2.contains("16/32"), "{}", reply.2);
    mock.assert_consumed();
}

#[tokio::test]
async fn proxmox_partial_node_failure_keeps_healthy_stats() {
    let mut fixture: Fixture = serde_json::from_str(include_str!("fixtures/m4/proxmox.json")).unwrap();
    fixture.poll[0].response = json!({"data":[{"node":"offline"},{"node":"node1"}]});
    let unavailable = |step: &Exchange, node| Exchange {
        path: step.path.replace("/node1/", node),
        response: json!({"error":"node unavailable"}),
        status: Some(500),
        ..step.clone()
    };
    let mut steps = vec![fixture.poll[0].clone()];
    for step in &fixture.poll[1..] {
        steps.push(unavailable(step, "/offline/"));
        steps.push(step.clone());
    }
    let test = Mock::start(&fixture.test).await;
    let poll = Mock::start(&steps).await;
    let site = Site::new().await;
    site.verify(&fixture, &test.url, &poll.url).await;
    test.assert_consumed();
    poll.assert_consumed();

    let poll = Mock::start(&[
        fixture.poll[0].clone(),
        unavailable(&fixture.poll[1], "/offline/"),
        unavailable(&fixture.poll[1], "/node1/"),
    ])
    .await;
    let id = site.tile(PROXMOX, &poll.url, &fixture.config).await;
    assert_eq!(site.get(&format!("/get_stats/{id}")).await.2, DORMANT);
    poll.assert_consumed();
}

#[tokio::test]
async fn unifi_rejects_unsafe_sites_before_login() {
    let site = Site::new().await;
    let mock = Mock::start(&[]).await;
    for site_id in ["../etc", "a/b", "one?two", ".", "%2e", "a..b"] {
        let config = json!({"site":site_id,"username":"fixture","password":"fixture"});
        assert_eq!(
            site.test(UNIFI, &mock.url, None, &config).await.0,
            StatusCode::BAD_REQUEST
        );
        let id = site.tile(UNIFI, &mock.url, &config).await;
        assert_eq!(site.get(&format!("/get_stats/{id}")).await.2, DORMANT);
    }
    mock.assert_consumed();
}

#[tokio::test]
async fn deluge_gzip_cannot_expand_past_remaining_poll_budget() {
    let fixture: Fixture = serde_json::from_str(include_str!("fixtures/m4/deluge.json")).unwrap();
    let site = Site::new().await;
    let mut steps = fixture.poll;
    // Each decompressed reply is below 2 MiB. Together they exceed the budget.
    steps[0].response = json!(format!(
        r#"{{"result":true,"padding":"{}"}}"#,
        "x".repeat(1_100_000)
    ));
    steps[1].response = json!(format!(
        r#"{{"result":{{"stats":{{}}}},"padding":"{}"}}"#,
        "x".repeat(1_100_000)
    ));
    steps.iter_mut().for_each(|s| s.gzip = true);
    let mock = Mock::start(&steps).await;
    let id = site.tile(DELUGE, &mock.url, &fixture.config).await;
    assert_eq!(site.get(&format!("/get_stats/{id}")).await.2, DORMANT);
    mock.assert_consumed();

    let mut step = steps.remove(0);
    step.response = json!("x");
    step.repeat = Some(2 * 1024 * 1024 + 1);
    let mock = Mock::start(&[step]).await;
    assert_eq!(
        site.test(DELUGE, &mock.url, None, &fixture.config).await.0,
        StatusCode::BAD_GATEWAY
    );
    mock.assert_consumed();
}

#[tokio::test]
async fn retired_readarr_stays_launcher_only() {
    let site = Site::new().await;
    let id = "533ab349d29dba8f2ecc5a552ba8846a9453f82a";
    let reply = site.get(&format!("/single/{id}")).await;
    assert_eq!(reply.0, StatusCode::OK);
    let meta: Value = serde_json::from_str(&reply.2).unwrap();
    assert!(meta.get("custom").is_none());
    assert_eq!(site.get("/view/Readarr.config").await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        site.test(id, "http://127.0.0.1:9", None, &json!({})).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn lidarr() {
    identity(include_str!("fixtures/m4/lidarr.json")).await;
}

#[tokio::test]
async fn emby() {
    identity(include_str!("fixtures/m4/emby.json")).await;
}

#[tokio::test]
async fn nzbget() {
    identity(include_str!("fixtures/m4/nzbget.json")).await;
}

#[tokio::test]
async fn deluge() {
    identity(include_str!("fixtures/m4/deluge.json")).await;
}

#[tokio::test]
async fn nextcloud() {
    identity(include_str!("fixtures/m4/nextcloud.json")).await;
}

#[tokio::test]
async fn nginxproxymanager() {
    identity(include_str!("fixtures/m4/nginxproxymanager.json")).await;
}

#[tokio::test]
async fn traefik() {
    identity(include_str!("fixtures/m4/traefik.json")).await;
}

#[tokio::test]
async fn paperlessngx() {
    identity(include_str!("fixtures/m4/paperlessngx.json")).await;
}

#[tokio::test]
async fn glances() {
    identity(include_str!("fixtures/m4/glances.json")).await;
}

#[tokio::test]
async fn netdata() {
    identity(include_str!("fixtures/m4/netdata.json")).await;
}

#[tokio::test]
async fn gitea() {
    identity(include_str!("fixtures/m4/gitea.json")).await;
}

#[tokio::test]
async fn gitea_config_test_checks_response_shape() {
    let fixture: Fixture = serde_json::from_str(include_str!("fixtures/m4/gitea.json")).unwrap();
    let site = Site::new().await;
    let cases = [
        (json!({}), StatusCode::BAD_GATEWAY),
        (json!([]), StatusCode::OK),
        (json!({"data":[]}), StatusCode::OK),
        (json!({"data":null}), StatusCode::OK),
    ];
    for (response, expected) in cases {
        let mock = Mock::start(&[Exchange {
            response,
            ..fixture.test[0].clone()
        }])
        .await;
        assert_eq!(
            site.test(&fixture.appid, &mock.url, None, &fixture.config)
                .await
                .0,
            expected
        );
        mock.assert_consumed();
    }
}

#[tokio::test]
async fn speedtesttracker() {
    identity(include_str!("fixtures/m4/speedtesttracker.json")).await;
}

#[tokio::test]
async fn homeassistant() {
    identity(include_str!("fixtures/m4/homeassistant.json")).await;
}

#[tokio::test]
async fn uptimekuma() {
    identity(include_str!("fixtures/m4/uptimekuma.json")).await;
}

#[tokio::test]
async fn uptimekuma_zero_monitors_and_invalid_responses() {
    let mut fixture: Fixture = serde_json::from_str(include_str!("fixtures/m4/uptimekuma.json")).unwrap();
    let site = Site::new().await;
    fixture.status = "inactive".into();
    fixture.labels = BTreeMap::from([("Up".into(), "0".into()), ("Down".into(), "0".into())]);
    for response in [
        "# TYPE process_cpu_seconds_total counter\nprocess_cpu_seconds_total 12.5\n",
        "# TYPE monitor_status gauge\n",
    ] {
        let step = Exchange {
            response: json!(response),
            ..fixture.test[0].clone()
        };
        let mock = Mock::start(&[step.clone(), step]).await;
        site.verify(&fixture, &mock.url, &mock.url).await;
        mock.assert_consumed();
    }
    for (response, status) in [
        ("<!doctype html><title>Login</title>", 200),
        ("# TYPE monitor_status not_a_type\n", 200),
        (
            "# TYPE monitor_status gauge\n# TYPE monitor_status counter\n",
            200,
        ),
        ("monitor_status 1\n", 500),
    ] {
        let mock = Mock::start(&[Exchange {
            response: json!(response),
            status: Some(status),
            ..fixture.test[0].clone()
        }])
        .await;
        assert_eq!(
            site.test(&fixture.appid, &mock.url, None, &fixture.config)
                .await
                .0,
            StatusCode::BAD_GATEWAY
        );
        mock.assert_consumed();
    }
}

#[tokio::test]
async fn proxmox() {
    identity(include_str!("fixtures/m4/proxmox.json")).await;
}

#[tokio::test]
async fn proxmox_all_qemu_failures_fail_while_empty_inventory_succeeds() {
    let fixture: Fixture = serde_json::from_str(include_str!("fixtures/m4/proxmox.json")).unwrap();
    let site = Site::new().await;

    let mut failed_qemu = fixture.poll.clone();
    failed_qemu[2].status = Some(500);
    failed_qemu[2].response = json!({"error":"qemu unavailable"});
    // Only nodes + status + failed qemu are requested before aborting.
    let mock = Mock::start(&failed_qemu[..3]).await;
    let id = site.tile(PROXMOX, &mock.url, &fixture.config).await;
    assert_eq!(site.get(&format!("/get_stats/{id}")).await.2, DORMANT);
    mock.assert_consumed();

    let mut empty_qemu = fixture.poll.clone();
    empty_qemu[2].response = json!({"data":[]});
    let mock = Mock::start(&empty_qemu).await;
    let id = site.tile(PROXMOX, &mock.url, &fixture.config).await;
    let reply = site.get(&format!("/get_stats/{id}")).await;
    assert!(reply.2.contains("0/0"), "{}", reply.2);
    mock.assert_consumed();
}

#[tokio::test]
async fn truenascore() {
    identity(include_str!("fixtures/m4/truenascore.json")).await;
}

#[tokio::test]
async fn unifi() {
    identity(include_str!("fixtures/m4/unifi.json")).await;
}

#[tokio::test]
async fn unifi_os_with_csrf_totp_and_logout() {
    identity(include_str!("fixtures/m4/unifi_os.json")).await;
}

#[tokio::test]
async fn truenas_auto_falls_back_to_rest() {
    let mut fixture: Fixture = serde_json::from_str(include_str!("fixtures/m4/truenascore.json")).unwrap();
    fixture.config["api_mode"] = json!("auto");
    let before = |steps: &mut Vec<Exchange>| {
        for path in ["/websocket", "/api/current"] {
            steps.insert(
                0,
                serde_json::from_value(json!({"path":path,"response":"","status":404})).unwrap(),
            );
        }
    };
    before(&mut fixture.test);
    before(&mut fixture.poll);
    let site = Site::new().await;
    let test = Mock::start(&fixture.test).await;
    let poll = Mock::start(&fixture.poll).await;
    site.verify(&fixture, &test.url, &poll.url).await;
    test.assert_consumed();
    poll.assert_consumed();
}
