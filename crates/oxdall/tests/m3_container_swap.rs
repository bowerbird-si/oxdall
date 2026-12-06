//! Rehearse a sequential LinuxServer volume swap with the released CLI interface.
#![cfg(unix)]
#![cfg(test)]

mod common;

use std::{
    fs,
    io::{BufRead as _, BufReader},
    net::{SocketAddr, TcpListener},
    os::unix::fs::PermissionsExt as _,
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use oxdall::container::{Bootstrap, BootstrapError};
use reqwest::{Client, StatusCode};
use tempfile::TempDir;
use x509_parser::{extensions::GeneralName, parse_x509_certificate};

const NGINX: &str = "nginx/site-confs/default.conf";
// Independently authored from the observed stock policy contract. The original
// GPL site configuration is not redistributed.
const STOCK: &str = r#"
server {
    listen 80 default_server;
    listen [::]:80 default_server;
    listen 443 ssl default_server;
    listen [::]:443 ssl default_server;
    include /config/nginx/ssl.conf;
    root /app/www/public;
    index index.php index.html;
    location / {
        try_files $uri $uri/ /index.php?$query_string;
    }
    location ~ \.php$ {
        include /etc/nginx/fastcgi_params;
        fastcgi_pass 127.0.0.1:9000;
    }
}
"#;
const KEY: &str = "base64:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const PIXEL: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a4xkAAAAASUVORK5CYII=";

fn command(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oxdall"));
    command.env_clear().env("TZ", "UTC").current_dir(root);
    command
}

fn serve(root: &Path, http: SocketAddr, https: SocketAddr) -> Command {
    let mut command = command(root);
    command
        .args(["serve", "--container", "--config-dir"])
        .arg(root)
        .arg("--http-addr")
        .arg(http.to_string())
        .arg("--https-addr")
        .arg(https.to_string());
    command
}

struct Server {
    process: Child,
    http: String,
    https: Option<String>,
    log: mpsc::Receiver<String>,
}

impl Server {
    fn start(command: &mut Command, https: bool) -> Self {
        let mut process = command.stderr(Stdio::piped()).spawn().unwrap();
        let stderr = process.stderr.take().unwrap();
        let (output, log) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if output.send(line).is_err() {
                    break;
                }
            }
        });
        let mut server = Self {
            process,
            http: String::new(),
            https: None,
            log,
        };
        let mut startup = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        while server.http.is_empty() || (https && server.https.is_none()) {
            let line = server
                .log
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| panic!("container did not start ({error}): {startup:?}"));
            if let Some(addr) = line.strip_prefix("oxdall HTTP listening on ") {
                server.http = format!("http://{addr}");
            }
            if let Some(addr) = line.strip_prefix("oxdall HTTPS listening on ") {
                let address: SocketAddr = addr.parse().unwrap();
                server.https = Some(format!("https://localhost:{}", address.port()));
            }
            startup.push(line);
        }
        // Keep startup diagnostics in the test log.
        eprintln!("{}", startup.join("\n"));
        server
    }

    fn stop(mut self) {
        use nix::{
            sys::signal::{Signal, kill},
            unistd::Pid,
        };

        kill(
            Pid::from_raw(i32::try_from(self.process.id()).unwrap()),
            Signal::SIGTERM,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if let Some(status) = self.process.try_wait().unwrap() {
                assert!(status.success(), "unclean stop: {status}");
                return;
            }
            assert!(Instant::now() < deadline, "container did not stop");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn urls(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.http.as_str()).chain(self.https.as_deref())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn ephemeral(root: &Path) -> Command {
    let address = ([127, 0, 0, 1], 0).into();
    serve(root, address, address)
}

fn client(root: &Path) -> Client {
    let mut builder = Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .resolve("localhost", ([127, 0, 0, 1], 0).into());
    if let Ok(cert) = fs::read(root.join("keys/cert.crt")) {
        builder = builder.add_root_certificate(reqwest::Certificate::from_pem(&cert).unwrap());
    }
    builder.build().unwrap()
}

fn volume() -> TempDir {
    let root = tempfile::tempdir().unwrap();
    // Make the scratch mount traversable by the worker if the test runs as root.
    if nix::unistd::geteuid().is_root() {
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o777)).unwrap();
    }
    root
}

fn stock_nginx(root: &Path) {
    fs::create_dir_all(root.join("nginx/site-confs")).unwrap();
    fs::write(root.join(NGINX), STOCK).unwrap();
    fs::write(root.join("nginx/ssl.conf"), "ssl_protocols TLSv1.2 TLSv1.3;\n").unwrap();
}

async fn manifest(db: &Path) -> Vec<String> {
    let pool = common::direct(db).await;
    let mut rows = Vec::new();
    for query in [
        "SELECT json_array(id, username, password, public_front) FROM users ORDER BY id",
        "SELECT json_array(id, title, type, user_id, description, deleted_at) FROM items ORDER BY id",
        "SELECT json_array(item_id, tag_id, created_at, updated_at) FROM item_tag ORDER BY item_id, tag_id, created_at",
    ] {
        rows.extend(
            sqlx::query_scalar::<_, String>(query)
                .fetch_all(&pool)
                .await
                .unwrap(),
        );
    }
    pool.close().await;
    rows
}

#[tokio::test]
async fn populated_heimdall_volume_swaps_sequentially() {
    let source = volume();
    let target = volume();
    let root = target.path();
    let original_db = source.path().join("app.sqlite");
    common::prepare(&original_db).await.close().await;
    // The test can use the database generated by the pinned PHP oracle instead.
    // The checked-in synthetic rows have the same login and preservation cases.
    let www = root.join("www");
    fs::create_dir(&www).unwrap();
    let db = www.join("app.sqlite");
    fs::copy(&original_db, &db).unwrap();
    let before = manifest(&db).await;
    assert!(before.iter().any(|row| row.contains("$2y$")));
    assert!(before.iter().any(|row| row.contains("{malformed")));
    let env = format!("APP_KEY={KEY}\nAPP_URL=http://localhost\n");
    fs::write(www.join(".env"), &env).unwrap();
    let search = include_bytes!("../resources/searchproviders.yaml");
    fs::write(www.join("searchproviders.yaml"), search).unwrap();
    let upload = STANDARD.decode(PIXEL).unwrap();
    for bucket in ["avatars", "backgrounds", "icons"] {
        fs::create_dir(www.join(bucket)).unwrap();
        fs::write(www.join(bucket).join("kept.png"), &upload).unwrap();
    }
    stock_nginx(root);
    if nix::unistd::geteuid().is_root() {
        for path in [&www, &db] {
            nix::unistd::chown(path, Some(911.into()), Some(911.into())).unwrap();
        }
    }

    let first = Server::start(&mut ephemeral(root), true);
    let web = client(root);
    for url in first.urls() {
        let health = web.get(format!("{url}/health")).send().await.unwrap();
        assert_eq!(health.status(), StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&health.bytes().await.unwrap()).unwrap(),
            serde_json::json!({"status":"ok","items":4,"users":3})
        );
        let dashboard = web.get(format!("{url}/")).send().await.unwrap();
        assert_eq!(dashboard.status(), StatusCode::OK);
        assert!(dashboard.text().await.unwrap().contains("Shared tile"));
        for bucket in ["avatars", "backgrounds", "icons"] {
            let response = web
                .get(format!("{url}/storage/{bucket}/kept.png"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.bytes().await.unwrap().as_ref(), upload);
        }
        let editor = web
            .get(format!("{url}/items"))
            .basic_auth("editor", Some(common::EDITOR_PASSWORD))
            .send()
            .await
            .unwrap();
        assert_eq!(editor.status(), StatusCode::OK);
        assert!(editor.text().await.unwrap().contains("Private torrents"));
        let wrong = web
            .get(format!("{url}/items"))
            .basic_auth("editor", Some("wrong"))
            .send()
            .await
            .unwrap();
        assert!(!wrong.text().await.unwrap().contains("Private torrents"));
    }
    first.stop();
    fs::write(root.join("nginx/.htpasswd"), "broken-but-unreferenced\n").unwrap();
    let second = Server::start(&mut ephemeral(root), true);
    for url in second.urls() {
        assert_eq!(
            web.get(format!("{url}/health")).send().await.unwrap().status(),
            StatusCode::OK
        );
    }
    second.stop();
    assert_eq!(manifest(&db).await, before);
    assert_eq!(fs::read_to_string(www.join(".env")).unwrap(), env);
    assert_eq!(fs::read(www.join("searchproviders.yaml")).unwrap(), search);
    for bucket in ["avatars", "backgrounds", "icons"] {
        assert_eq!(fs::read(www.join(bucket).join("kept.png")).unwrap(), upload);
    }
}

#[tokio::test]
async fn nginx_basic_auth_is_enforced_on_both_listeners() {
    let temp = volume();
    let root = temp.path();
    stock_nginx(root);
    fs::write(
        root.join(NGINX),
        r#"server { auth_basic "Fixture"; auth_basic_user_file /config/nginx/.htpasswd; }"#,
    )
    .unwrap();
    let password = "volume-basic";
    let hash = bcrypt::hash_with_salt(password, 4, [42; 16])
        .unwrap()
        .format_for_version(bcrypt::Version::TwoY);
    fs::write(root.join("nginx/.htpasswd"), format!("fixture:{hash}\n")).unwrap();
    let server = Server::start(ephemeral(root).env("APP_URL", "http://localhost/dash"), true);
    let web = client(root);
    for url in server.urls() {
        for (path, allowed) in [
            ("/dash", StatusCode::OK),
            ("/dash/health", StatusCode::OK),
            ("/dash/", StatusCode::SEE_OTHER),
        ] {
            let target = format!("{url}{path}");
            let unauthenticated = web.get(&target).send().await.unwrap();
            assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
            assert!(
                unauthenticated.headers()["www-authenticate"]
                    .to_str()
                    .unwrap()
                    .starts_with("Basic ")
            );
            assert_eq!(
                web.get(&target)
                    .basic_auth("fixture", Some("wrong"))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::UNAUTHORIZED
            );
            assert_eq!(
                web.get(&target)
                    .basic_auth("fixture", Some(password))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                allowed
            );
        }
    }
    server.stop();
}

#[tokio::test]
async fn unmanaged_nginx_fails_before_either_bind_unless_overridden() {
    let temp = volume();
    let root = temp.path();
    stock_nginx(root);
    let http = TcpListener::bind("127.0.0.1:0").unwrap();
    let https = TcpListener::bind("127.0.0.1:0").unwrap();
    for rule in [
        "auth_request /check;",
        "listen 127.0.0.1:80;",
        "location / { try_files $uri =403; }",
        "allow 127.0.0.1; deny all;",
        "include /config/nginx/custom.conf;",
    ] {
        fs::write(root.join(NGINX), format!("server {{ {rule} }}")).unwrap();
        let output = serve(root, http.local_addr().unwrap(), https.local_addr().unwrap())
            .output()
            .unwrap();
        assert!(!output.status.success());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains("unmanaged nginx access control"), "{stderr}");
        assert!(!stderr.contains("listener"), "{stderr}");
        assert!(!root.join("www").exists());
    }
    let server = Server::start(ephemeral(root).env("OXDALL_ALLOW_UNMANAGED_NGINX", "true"), true);
    let web = client(root);
    for url in server.urls() {
        assert_eq!(
            web.get(format!("{url}/health")).send().await.unwrap().status(),
            StatusCode::OK
        );
    }
    server.stop();
}

#[tokio::test]
async fn tls_pair_is_generated_reused_or_rejected_if_incomplete() {
    let temp = volume();
    let root = temp.path();
    let cert_path = root.join("keys/cert.crt");
    let key_path = root.join("keys/cert.key");
    let env_path = root.join("www/.env");
    let mut startup = ephemeral(root);
    #[cfg(target_os = "linux")]
    if std::env::var_os("TEST_OXDALL_PRIVILEGED_PORTS").is_some() {
        assert!(nix::unistd::geteuid().is_root());
        assert_eq!(
            fs::read_to_string("/proc/sys/net/ipv4/ip_unprivileged_port_start")
                .unwrap()
                .trim(),
            "1024",
        );
        startup = serve(root, ([127, 0, 0, 1], 80).into(), ([127, 0, 0, 1], 443).into());
    }
    let first = Server::start(&mut startup, true);
    #[cfg(target_os = "linux")]
    if nix::unistd::geteuid().is_root() {
        use std::os::unix::fs::MetadataExt as _;
        let status = fs::read_to_string(format!("/proc/{}/status", first.process.id())).unwrap();
        for field in ["Uid:", "Gid:"] {
            let ids = status.lines().find(|line| line.starts_with(field)).unwrap();
            assert!(ids.split_whitespace().skip(1).all(|id| id == "911"), "{ids}");
        }
        let groups = status.lines().find(|line| line.starts_with("Groups:")).unwrap();
        assert_eq!(groups.split_whitespace().count(), 1);
        for path in [
            "www",
            "www/avatars",
            "www/backgrounds",
            "www/icons",
            "www/logs",
            "www/.env",
            "www/searchproviders.yaml",
            "keys",
            "keys/cert.crt",
            "keys/cert.key",
        ] {
            let metadata = fs::metadata(root.join(path)).unwrap();
            assert_eq!((metadata.uid(), metadata.gid()), (911, 911), "{path}");
        }
    }
    let cert = fs::read(&cert_path).unwrap();
    let key = fs::read(&key_path).unwrap();
    let env = fs::read_to_string(&env_path).unwrap();
    use rustls::pki_types::{CertificateDer, pem::PemObject as _};
    let der = CertificateDer::from_pem_slice(&cert).unwrap();
    let (_, parsed) = parse_x509_certificate(&der).unwrap();
    assert_eq!(
        parsed.validity().not_after.timestamp() - parsed.validity().not_before.timestamp(),
        3650 * 24 * 60 * 60
    );
    assert_eq!(
        parsed
            .subject_alternative_name()
            .unwrap()
            .unwrap()
            .value
            .general_names,
        [GeneralName::DNSName("localhost")]
    );
    for (path, mode) in [(&cert_path, 0o644), (&key_path, 0o600), (&env_path, 0o600)] {
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, mode);
    }
    let generated = env.strip_prefix("APP_KEY=base64:").unwrap().trim_end();
    assert_eq!(STANDARD.decode(generated).unwrap().len(), 32);
    let web = client(root);
    assert_eq!(
        web.get(format!("{}/health", first.https.as_ref().unwrap()))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    first.stop();
    #[cfg(target_os = "linux")]
    assert_unprivileged_bind_is_denied(root);
    let second = Server::start(&mut ephemeral(root), true);
    assert_eq!(
        web.get(format!("{}/health", second.https.as_ref().unwrap()))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    second.stop();
    assert_eq!(fs::read(&cert_path).unwrap(), cert);
    assert_eq!(fs::read(&key_path).unwrap(), key);
    assert_eq!(fs::read_to_string(&env_path).unwrap(), env);
    fs::remove_file(&key_path).unwrap();
    assert!(matches!(
        Bootstrap::prepare(root),
        Err(BootstrapError::IncompleteTlsPair)
    ));
    let output = ephemeral(root).output().unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("incomplete TLS pair")
    );
    assert!(!key_path.exists());
}

#[cfg(target_os = "linux")]
fn assert_unprivileged_bind_is_denied(root: &Path) {
    const CAP_NET_BIND_SERVICE: u64 = 1 << 10;
    let first_unprivileged = fs::read_to_string("/proc/sys/net/ipv4/ip_unprivileged_port_start")
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok());
    let effective_caps = fs::read_to_string("/proc/self/status").ok().and_then(|status| {
        let cap = status.lines().find_map(|line| line.strip_prefix("CapEff:"))?;
        u64::from_str_radix(cap.trim(), 16).ok()
    });
    if nix::unistd::geteuid().is_root()
        || first_unprivileged.is_none_or(|port| port <= 80)
        || effective_caps.is_none_or(|mask| mask & CAP_NET_BIND_SERVICE != 0)
    {
        return;
    }
    let output = serve(root, ([127, 0, 0, 1], 80).into(), ([127, 0, 0, 1], 0).into())
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("could not set up listener on 127.0.0.1:80"),
        "{stderr}"
    );
    assert!(
        stderr.contains(&std::io::Error::from_raw_os_error(nix::errno::Errno::EACCES as i32).to_string()),
        "{stderr}"
    );
}

#[tokio::test]
async fn file_secrets_override_dotenv_and_supported_apps_are_ignored() {
    let temp = volume();
    let root = temp.path();
    let www = root.join("www");
    fs::create_dir(&www).unwrap();
    if nix::unistd::geteuid().is_root() {
        nix::unistd::chown(&www, Some(911.into()), Some(911.into())).unwrap();
    }
    let env = b"APP_KEY=bad-dotenv-key\nDB_PASSWORD=dotenv-password\n";
    fs::write(www.join(".env"), env).unwrap();
    // A dangling symlink proves bootstrap doesn't traverse the obsolete catalog.
    std::os::unix::fs::symlink("not-installed", www.join("SupportedApps")).unwrap();
    let app_key = root.join("application-key");
    let db_password = root.join("database-password");
    fs::write(&app_key, format!("{KEY}\r\n")).unwrap();
    fs::write(&db_password, "from-file\n").unwrap();
    let https = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = Server::start(
        serve(root, ([127, 0, 0, 1], 0).into(), https.local_addr().unwrap())
            .env("APP_KEY", "bad-process-key")
            .env("DB_PASSWORD", "bad-process-password")
            .env("FILE__APP_KEY", app_key)
            .env("FILE__DB_PASSWORD", db_password)
            .env("OXDALL_DISABLE_HTTPS", "true"),
        false,
    );
    assert_eq!(
        client(root)
            .get(format!("{}/health", server.http))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert!(!root.join("keys/cert.crt").exists());
    assert!(
        fs::symlink_metadata(www.join("SupportedApps"))
            .unwrap()
            .is_symlink()
    );
    assert_eq!(fs::read(www.join(".env")).unwrap(), env);
    server.stop();
}

#[test]
fn cli_help_and_version_do_not_need_a_volume() {
    let root = tempfile::tempdir().unwrap();
    for flag in ["--help", "--version"] {
        let output = command(root.path()).arg(flag).output().unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        assert!(!output.stdout.is_empty());
    }
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn only_native_https_sets_secure_session_and_remember_cookies_on_http_app_url() {
    let temp = volume();
    let root = temp.path();
    stock_nginx(root);
    let server = Server::start(ephemeral(root).env("APP_URL", "http://localhost"), true);
    let token = "d51555f2-d1aa-469b-8952-ed2e59b8ecc9";
    let db = common::direct(&root.join("www/app.sqlite")).await;
    sqlx::query("UPDATE users SET autologin=? WHERE id=1")
        .bind(token)
        .execute(&db)
        .await
        .unwrap();
    let web = client(root);
    for url in server.urls() {
        let response = web.get(format!("{url}/autologin/{token}")).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let cookies: Vec<_> = response.headers().get_all("set-cookie").iter().collect();
        assert_eq!(cookies.len(), 2);
        assert!(cookies[0].to_str().unwrap().starts_with("heimdall_session="));
        assert!(cookies[1].to_str().unwrap().starts_with("heimdall_remember="));
        for cookie in cookies {
            assert_eq!(
                cookie.to_str().unwrap().contains("; Secure"),
                url.starts_with("https://")
            );
        }
    }
    server.stop();
}
