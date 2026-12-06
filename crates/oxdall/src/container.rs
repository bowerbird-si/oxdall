//! LinuxServer-compatible volume initialization and native HTTP/TLS serving.

use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        io::AsFd,
    },
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use axum::{Router, extract::ConnectInfo};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use nix::{
    fcntl::OFlag,
    sys::stat::{Mode, umask},
    unistd::{Gid, Uid, fchown, geteuid, setgid, setgroups, setuid},
};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _},
};
use thiserror::Error;
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::Semaphore,
};
use tokio_rustls::TlsAcceptor;
use tower::ServiceExt as _;

use crate::{
    OxdallError,
    config::{self, Config},
    data::OxdallDb,
    nginx_gate::{self, NginxAccessPolicy},
    web,
};

const ENV_LIMIT: usize = 1024 * 1024;
const TLS_LIMIT: usize = 4 * 1024 * 1024;
const SEARCH_PROVIDERS: &[u8] = include_bytes!("../resources/searchproviders.yaml");
const CONNECTIONS: u32 = 128;
const CONNECTION_DEADLINE: Duration = Duration::from_secs(30);

/// Container startup failures. Errors do not include secret contents.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum BootstrapError {
    /// An environment setting is invalid.
    #[error("invalid container setting {0}")]
    InvalidSetting(&'static str),
    /// A filesystem operation failed.
    #[error("could not {operation} {path}: {source}")]
    Io {
        /// The attempted operation.
        operation: &'static str,
        /// The affected path.
        path: PathBuf,
        /// The operating system error.
        #[source]
        source: io::Error,
    },
    /// The operating system could not supply randomness.
    #[error("could not obtain operating-system randomness")]
    Random,
    /// Only one of the two TLS files exists.
    #[error("incomplete TLS pair: provide both cert.crt and cert.key, or remove both")]
    IncompleteTlsPair,
    /// TLS files exist but are not readable by the worker identity.
    #[error("TLS files are not readable as the configured PUID:PGID")]
    UnreadableTlsPair,
    /// The TLS PEM certificate and private key were invalid or did not match.
    #[error("invalid TLS certificate or private key")]
    InvalidTlsPair,
    /// Self-signed certificate generation failed.
    #[error("could not generate a self-signed TLS certificate")]
    CertificateGeneration,
    /// Application configuration, inherited access control, or serving failed.
    #[error(transparent)]
    App(#[from] OxdallError),
    /// A listener could not bind or be configured.
    #[error("could not set up listener on {addr}: {source}")]
    Bind {
        /// Address requested by the caller.
        addr: SocketAddr,
        /// Socket operation error.
        #[source]
        source: io::Error,
    },
    /// Changing the process identity or volume ownership failed.
    #[error("could not {operation}: {source}")]
    Identity {
        /// The attempted operation.
        operation: &'static str,
        /// The operating system error.
        #[source]
        source: nix::errno::Errno,
    },
}

fn io_err(path: &Path, operation: &'static str, source: io::Error) -> BootstrapError {
    BootstrapError::Io {
        path: path.into(),
        operation,
        source,
    }
}

fn identity_err(operation: &'static str) -> impl FnOnce(nix::errno::Errno) -> BootstrapError {
    move |source| BootstrapError::Identity { operation, source }
}

fn bind_listeners(
    http_addr: SocketAddr,
    https_addr: Option<SocketAddr>,
) -> Result<(TcpListener, Option<TcpListener>), BootstrapError> {
    fn bind(addr: SocketAddr) -> Result<TcpListener, BootstrapError> {
        let setup = || {
            let listener = TcpListener::bind(addr)?;
            listener.set_nonblocking(true)?;
            Ok(listener)
        };
        setup().map_err(|source| BootstrapError::Bind { addr, source })
    }
    Ok((bind(http_addr)?, https_addr.map(bind).transpose()?))
}

/// Set the worker umask, then clear supplementary groups and drop GID and UID.
///
/// Call during single-threaded startup after binding sockets and before starting
/// the server runtime. An already unprivileged process keeps its identity.
fn drop_privileges(puid: u32, pgid: u32, mask: u32) -> Result<(), BootstrapError> {
    if puid == 0 || pgid == 0 || mask > 0o777 {
        return Err(BootstrapError::InvalidSetting("PUID/PGID/UMASK"));
    }
    umask(Mode::from_bits_truncate(mask));
    if geteuid().is_root() {
        setgroups(&[]).map_err(identity_err("clear supplementary groups"))?;
        setgid(Gid::from_raw(pgid)).map_err(identity_err("drop GID"))?;
        setuid(Uid::from_raw(puid)).map_err(identity_err("drop UID"))?;
    }
    Ok(())
}

fn present(path: &Path) -> Result<bool, BootstrapError> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_err(path, "inspect", e)),
    }
}

fn read(path: &Path, max: usize) -> Result<Vec<u8>, BootstrapError> {
    read_regular(path, max, true)
}

fn read_regular(path: &Path, max: usize, no_follow: bool) -> Result<Vec<u8>, BootstrapError> {
    let mut flags = OFlag::O_NONBLOCK;
    if no_follow {
        flags |= OFlag::O_NOFOLLOW;
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits())
        .open(path)
        .map_err(|e| io_err(path, "open", e))?;
    if !file.metadata().map_err(|e| io_err(path, "inspect", e))?.is_file() {
        return Err(io_err(path, "read", io::Error::other("expected regular file")));
    }
    let mut bytes = Vec::new();
    file.take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| io_err(path, "read", e))?;
    if bytes.len() > max {
        return Err(io_err(path, "read", io::Error::other("file is too large")));
    }
    Ok(bytes)
}

#[derive(Clone, Copy)]
struct Owner {
    uid: u32,
    gid: u32,
}

impl Owner {
    fn ids(self) -> (Option<Uid>, Option<Gid>) {
        (Some(Uid::from_raw(self.uid)), Some(Gid::from_raw(self.gid)))
    }

    fn set(self, file: &impl AsFd) -> Result<(), BootstrapError> {
        if geteuid().is_root() {
            let (uid, gid) = self.ids();
            fchown(file, uid, gid).map_err(identity_err("change file owner"))?;
        }
        Ok(())
    }

    fn can_read(self, path: &Path) -> Result<bool, BootstrapError> {
        let path = path.canonicalize().map_err(|e| io_err(path, "resolve", e))?;
        for (i, entry) in path.ancestors().enumerate() {
            let metadata = entry.metadata().map_err(|e| io_err(entry, "inspect", e))?;
            let shift = if metadata.uid() == self.uid {
                6
            } else if metadata.gid() == self.gid {
                3
            } else {
                0
            };
            let required = if i == 0 { 4 } else { 1 };
            if (metadata.mode() >> shift) & required == 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn ensure_dir(path: &Path, owner: Owner, mode: u32) -> Result<(), BootstrapError> {
    match fs::create_dir(path) {
        Ok(()) => {
            let dir = OpenOptions::new()
                .read(true)
                .custom_flags((OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW).bits())
                .open(path)
                .map_err(|e| io_err(path, "open directory", e))?;
            dir.set_permissions(fs::Permissions::from_mode(mode))
                .map_err(|e| io_err(path, "set permissions on", e))?;
            owner.set(&dir)?;
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let metadata = path.symlink_metadata().map_err(|e| io_err(path, "inspect", e))?;
            if !metadata.is_dir() {
                return Err(io_err(path, "use", io::Error::other("expected real directory")));
            }
        }
        Err(e) => return Err(io_err(path, "create directory", e)),
    }
    Ok(())
}

fn create_file(path: &Path, bytes: &[u8], mode: u32, owner: Option<Owner>) -> Result<(), BootstrapError> {
    // The creation mode is never broader than the intended final mode. Private
    // files stay private even if the umask is permissive.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .map_err(|e| io_err(path, "create", e))?;
    file.write_all(bytes).map_err(|e| io_err(path, "write", e))?;
    file.set_permissions(fs::Permissions::from_mode(mode))
        .map_err(|e| io_err(path, "set permissions on", e))?;
    if let Some(owner) = owner {
        owner.set(&file)?;
    }
    Ok(())
}

fn key_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn parse_settings(values: &BTreeMap<String, String>) -> Result<(Owner, u32), BootstrapError> {
    let identity = |key| -> Result<u32, BootstrapError> {
        values.get(key).map_or(Ok(911), |s| {
            s.parse::<u32>()
                .ok()
                .filter(|&n| n != 0 && n != u32::MAX)
                .ok_or(BootstrapError::InvalidSetting(key))
        })
    };
    let owner = Owner {
        uid: identity("PUID")?,
        gid: identity("PGID")?,
    };
    let mask = values.get("UMASK").map_or(Ok(0o022), |s| {
        u32::from_str_radix(s, 8)
            .ok()
            .filter(|&mask| mask <= 0o777)
            .ok_or(BootstrapError::InvalidSetting("UMASK"))
    })?;
    Ok((owner, mask))
}

fn exists_pair(cert: &Path, key: &Path) -> Result<bool, BootstrapError> {
    match (present(cert)?, present(key)?) {
        (true, true) => Ok(true),
        (false, false) => Ok(false),
        _ => Err(BootstrapError::IncompleteTlsPair),
    }
}

fn configure_tls(
    cert: &Path,
    key: &Path,
    exists: bool,
    owner: Owner,
) -> Result<Arc<ServerConfig>, BootstrapError> {
    if !exists {
        let generation = |_| BootstrapError::CertificateGeneration;
        let mut params = rcgen::CertificateParams::new(vec!["localhost".into()]).map_err(generation)?;
        params.not_before = time::OffsetDateTime::now_utc();
        params.not_after = params.not_before + time::Duration::days(3650);
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "localhost");
        let pair = rcgen::KeyPair::generate().map_err(generation)?;
        let certificate = params.self_signed(&pair).map_err(generation)?;
        // Never replace an existing key. A partial write aborts startup, and a
        // subsequent startup also rejects the incomplete pair.
        create_file(key, pair.serialize_pem().as_bytes(), 0o600, Some(owner))?;
        create_file(cert, certificate.pem().as_bytes(), 0o644, Some(owner))?;
    }
    if geteuid().is_root() && (!owner.can_read(cert)? || !owner.can_read(key)?) {
        return Err(BootstrapError::UnreadableTlsPair);
    }
    let cert_bytes = read(cert, TLS_LIMIT)?;
    let key_bytes = read(key, TLS_LIMIT)?;
    let certs = CertificateDer::pem_slice_iter(&cert_bytes)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| BootstrapError::InvalidTlsPair)?;
    let mut keys = PrivateKeyDer::pem_slice_iter(&key_bytes);
    let key = keys
        .next()
        .transpose()
        .map_err(|_| BootstrapError::InvalidTlsPair)?
        .ok_or(BootstrapError::InvalidTlsPair)?;
    if keys.next().is_some() {
        return Err(BootstrapError::InvalidTlsPair);
    }
    // This build deliberately uses the ring provider, which does not offer PQ KEX.
    #[allow(deprecated)]
    let config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|_| BootstrapError::InvalidTlsPair)?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|_| BootstrapError::InvalidTlsPair)?;
    Ok(Arc::new(config))
}

/// Prepared LinuxServer-compatible startup. Preparation has not opened any socket.
pub struct Bootstrap {
    config: Config,
    owner: Owner,
    mask: u32,
    timezone: String,
    tls: Option<Arc<ServerConfig>>,
    policy: NginxAccessPolicy,
}

impl Bootstrap {
    /// Resolve LinuxServer settings, check nginx access control, and initialize missing volume files.
    ///
    /// The existing application environment and TLS pair are never replaced. Unlike plain
    /// `serve`, this uses only the mounted dotenv file and the process environment.
    ///
    /// ```no_run
    /// let startup = oxdall::container::Bootstrap::prepare("/config")?;
    /// assert!(!startup.timezone().is_empty());
    /// # Ok::<(), oxdall::container::BootstrapError>(())
    /// ```
    pub fn prepare(root: impl AsRef<Path>) -> Result<Self, BootstrapError> {
        Self::from_environment(root.as_ref(), std::env::vars_os())
    }

    fn from_environment(
        root: &Path,
        entries: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
    ) -> Result<Self, BootstrapError> {
        let www = root.join("www");
        let keys = root.join("keys");
        let env_path = www.join(".env");
        let cert_path = keys.join("cert.crt");
        let key_path = keys.join("cert.key");
        for dir in [root, &www, &keys] {
            check_directory(dir)?;
        }
        let existing_env = present(&env_path)?;
        let mut values = if existing_env {
            config::parse_dotenv(&read(&env_path, ENV_LIMIT)?[..])?
        } else {
            BTreeMap::new()
        };
        let mut secrets = BTreeMap::new();
        for (key, value) in entries {
            let Ok(key) = key.into_string() else { continue };
            if let Some(name) = key.strip_prefix("FILE__") {
                if !key_name(name) {
                    return Err(BootstrapError::InvalidSetting("FILE__<VAR>"));
                }
                secrets.insert(name.to_owned(), PathBuf::from(value));
            } else if config::KNOWN.contains(&key.as_str())
                || matches!(key.as_str(), "PUID" | "PGID" | "UMASK" | "TZ")
            {
                let value = value
                    .into_string()
                    .map_err(|_| OxdallError::InvalidConfig { key: key.clone() })?;
                values.insert(key, value);
            }
        }
        for (name, path) in secrets {
            let bytes = read_regular(&path, ENV_LIMIT, false)?;
            let value =
                std::str::from_utf8(&bytes).map_err(|_| BootstrapError::InvalidSetting("FILE__<VAR>"))?;
            values.insert(name, value.trim_end_matches(['\r', '\n']).to_owned());
        }

        let (owner, mask) = parse_settings(&values)?;
        let timezone = values
            .get("TZ")
            .filter(|v| !v.is_empty())
            .map_or("UTC", String::as_str)
            .to_owned();
        if timezone != "UTC"
            && (!Path::new(&timezone)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
                || !Path::new("/usr/share/zoneinfo").join(&timezone).is_file())
        {
            return Err(BootstrapError::InvalidSetting("TZ"));
        }
        let mut config = Config::from_values(root.to_owned(), &values)?;
        let policy = nginx_gate::inspect(root, config.allow_unmanaged_nginx)?;
        let pair_exists = exists_pair(&cert_path, &key_path)?;

        for dir in [
            root.to_owned(),
            www.clone(),
            www.join("avatars"),
            www.join("backgrounds"),
            www.join("icons"),
            www.join("logs"),
            keys,
        ] {
            ensure_dir(&dir, owner, 0o777 & !mask)?;
        }
        if !existing_env {
            let mut random = [0; 32];
            getrandom::fill(&mut random).map_err(|_| BootstrapError::Random)?;
            let app_key = format!("base64:{}", STANDARD.encode(random));
            create_file(
                &env_path,
                format!("APP_KEY={app_key}\n").as_bytes(),
                0o600,
                Some(owner),
            )?;
            if config.app_key.is_none() {
                config.app_key = Some(app_key);
            }
        }
        let search = www.join("searchproviders.yaml");
        if !present(&search)? {
            create_file(&search, SEARCH_PROVIDERS, 0o666 & !mask, Some(owner))?;
        }
        if present(&www.join("SupportedApps"))? {
            eprintln!("info: legacy SupportedApps found and ignored.");
        }
        let tls = if config.disable_https {
            None
        } else {
            Some(configure_tls(&cert_path, &key_path, pair_exists, owner)?)
        };
        Ok(Self {
            config,
            owner,
            mask,
            timezone,
            tls,
            policy,
        })
    }

    /// The resolved LinuxServer `TZ` setting. Set it in the server process environment at launch.
    pub fn timezone(&self) -> &str {
        &self.timezone
    }

    /// Bind the checked listeners, drop privileges, then start the app runtime.
    ///
    /// Call only from the single-threaded server entry point. This changes process-wide
    /// identity and umask. Like Heimdall, this initializes SQLite as the worker, not root.
    pub fn serve(self, http: SocketAddr, https: SocketAddr) -> Result<(), BootstrapError> {
        let (http, https) = bind_listeners(http, self.tls.is_some().then_some(https))?;
        drop_privileges(self.owner.uid, self.owner.gid, self.mask)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(OxdallError::from)?;
        runtime.block_on(self.run(http, https))
    }

    async fn run(self, http: TcpListener, https: Option<TcpListener>) -> Result<(), BootstrapError> {
        let mut terminate = signal(SignalKind::terminate()).map_err(OxdallError::from)?;
        let mut interrupt = signal(SignalKind::interrupt()).map_err(OxdallError::from)?;
        let db = OxdallDb::connect(&self.config.database).await?;
        let router = web::router_with_policy(self.config, db, self.policy)?;
        let slots = Arc::new(Semaphore::new(CONNECTIONS as usize));
        let http = tokio::net::TcpListener::from_std(http).map_err(OxdallError::from)?;
        let https = https
            .map(tokio::net::TcpListener::from_std)
            .transpose()
            .map_err(OxdallError::from)?;
        eprintln!(
            "oxdall HTTP listening on {}",
            http.local_addr().map_err(OxdallError::from)?
        );
        if let Some(listener) = &https {
            eprintln!(
                "oxdall HTTPS listening on {}",
                listener.local_addr().map_err(OxdallError::from)?
            );
        }
        tokio::select! {
            result = serve_listener(&http, None, &router, &slots, CONNECTION_DEADLINE) => result.map_err(OxdallError::from)?,
            result = async {
                if let Some((listener, tls)) = https.as_ref().zip(self.tls) {
                    serve_listener(listener, Some(TlsAcceptor::from(tls)), &router, &slots, CONNECTION_DEADLINE).await
                } else {
                    std::future::pending().await
                }
            } => result.map_err(OxdallError::from)?,
            _ = terminate.recv() => (),
            _ = interrupt.recv() => (),
        }
        drop((http, https));
        // Stop accepting requests, but give in-flight requests time to finish.
        let _ = tokio::time::timeout(Duration::from_secs(8), slots.acquire_many(CONNECTIONS)).await;
        Ok(())
    }
}

fn check_directory(path: &Path) -> Result<(), BootstrapError> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(io_err(path, "use", io::Error::other("expected real directory"))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_err(path, "inspect", error)),
    }
}

async fn serve_listener(
    listener: &tokio::net::TcpListener,
    tls: Option<TlsAcceptor>,
    router: &Router,
    slots: &Arc<Semaphore>,
    deadline: Duration,
) -> io::Result<()> {
    loop {
        let (stream, peer) = listener.accept().await?;
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let (tls, router) = (tls.clone(), router.clone());
        tokio::spawn(async move {
            let _permit = permit;
            // Bound the entire connection, including request body reads and
            // socket writes after the handler has produced a response.
            let _ = tokio::time::timeout(deadline, async {
                if let Some(tls) = tls {
                    if let Ok(Ok(stream)) =
                        tokio::time::timeout(Duration::from_secs(5), tls.accept(stream)).await
                    {
                        serve_stream(stream, peer, router, true).await;
                    }
                } else {
                    serve_stream(stream, peer, router, false).await;
                }
            })
            .await;
        });
    }
}

async fn serve_stream(
    stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    peer: SocketAddr,
    router: Router,
    tls: bool,
) {
    let service = service_fn(move |mut request: hyper::Request<hyper::body::Incoming>| {
        request.extensions_mut().insert(ConnectInfo(peer));
        request.extensions_mut().insert(web::RequestIsTls(tls));
        router.clone().oneshot(request.map(axum::body::Body::new))
    });
    let _ = http1::Builder::new()
        .keep_alive(false)
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(5))
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Database;

    #[test]
    fn bootstrap_resolves_secret_files_into_application_configuration() {
        let volume = tempfile::tempdir().unwrap();
        let root = volume.path();
        fs::create_dir(root.join("www")).unwrap();
        fs::write(
            root.join("www/.env"),
            "DB_CONNECTION=mysql\nDB_PASSWORD=dotenv\nAPP_KEY=dotenv\n",
        )
        .unwrap();
        let secret = root.join("secret");
        fs::write(&secret, "file value \r\n").unwrap();
        let bootstrap = Bootstrap::from_environment(
            root,
            [
                ("OXDALL_DISABLE_HTTPS".into(), "true".into()),
                ("APP_KEY".into(), "process".into()),
                ("DB_PASSWORD".into(), "process".into()),
                ("FILE__APP_KEY".into(), secret.as_os_str().to_owned()),
                ("FILE__DB_PASSWORD".into(), secret.into_os_string()),
            ],
        )
        .unwrap();
        assert_eq!(bootstrap.config.app_key.as_deref(), Some("file value "));
        assert!(
            matches!(bootstrap.config.database, Database::Mysql { password, .. } if password == "file value ")
        );
    }
    #[tokio::test]
    async fn stalled_body_expires_and_releases_connection_slot() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let slots = Arc::new(Semaphore::new(1));
        let shared = slots.clone();
        let server = tokio::spawn(async move {
            let router = Router::new().route(
                "/",
                axum::routing::post(|body: axum::body::Bytes| async move { body }),
            );
            serve_listener(&listener, None, &router, &shared, Duration::from_millis(300))
                .await
                .unwrap();
        });
        let mut stalled = tokio::net::TcpStream::connect(addr).await.unwrap();
        stalled
            .write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 8\r\n\r\na")
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while slots.available_permits() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), stalled.read_to_end(&mut response))
            .await
            .unwrap()
            .unwrap();
        assert!(response.is_empty());
        let permit = tokio::time::timeout(Duration::from_secs(2), slots.acquire())
            .await
            .unwrap()
            .unwrap();
        drop(permit);
        let mut next = tokio::net::TcpStream::connect(addr).await.unwrap();
        next.write_all(b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\nok")
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), next.read_to_end(&mut response))
            .await
            .unwrap()
            .unwrap();
        assert!(response.starts_with(b"HTTP/1.1 200"));
        assert!(response.ends_with(b"ok"));
        server.abort();
    }
}
