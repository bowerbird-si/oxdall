//! Startup settings from Heimdall's Laravel .env and LinuxServer's secret-file convention.

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

use sqlx::sqlite::SqliteJournalMode;
use url::Url;

use crate::{OxdallError, Result};

/// The SQL backend and connection settings. Passwords are not printable via `Debug`.
#[non_exhaustive]
#[derive(Clone)]
pub enum Database {
    /// Local SQLite file, corresponding to Heimdall's `DB_CONNECTION=sqlite`.
    Sqlite {
        /// Database file or `:memory:`.
        path: PathBuf,
        /// SQLite journal mode.
        journal_mode: SqliteJournalMode,
    },
    /// MySQL or MariaDB, corresponding to Heimdall's `DB_CONNECTION=mysql`.
    Mysql {
        /// Server hostname.
        host: String,
        /// TCP port.
        port: u16,
        /// Database name.
        database: String,
        /// Connection user.
        username: String,
        /// Connection password.
        password: String,
        /// MySQL transport security mode.
        ssl_mode: MysqlTlsMode,
        /// Optional PEM certificate authority file.
        ssl_ca: Option<PathBuf>,
    },
}

/// MySQL transport security, corresponding to Heimdall's MySQL connection options.
///
/// ```
/// use oxdall::config::MysqlTlsMode;
/// assert_eq!(MysqlTlsMode::default(), MysqlTlsMode::Preferred);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum MysqlTlsMode {
    /// Do not negotiate TLS.
    Disabled,
    /// Use TLS when available without requiring it.
    #[default]
    Preferred,
    /// Require TLS without verifying certificates.
    Required,
    /// Require TLS and verify the certificate chain.
    VerifyCa,
    /// Require TLS and verify both the certificate chain and hostname.
    VerifyIdentity,
}

#[cfg(feature = "mysql")]
impl MysqlTlsMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Preferred => "preferred",
            Self::Required => "required",
            Self::VerifyCa => "verify_ca",
            Self::VerifyIdentity => "verify_identity",
        }
    }
}

impl Database {
    /// Selects the default SQLite journal mode for a local file.
    ///
    /// ```
    /// let db = oxdall::config::Database::sqlite("app.sqlite");
    /// ```
    pub fn sqlite(path: impl Into<PathBuf>) -> Self {
        Self::Sqlite {
            path: path.into(),
            journal_mode: SqliteJournalMode::Delete,
        }
    }
}

/// Oxdall's startup settings. Deliberately does not implement `Debug`.
#[derive(Clone)]
#[non_exhaustive]
pub struct Config {
    /// LinuxServer volume root.
    pub config_dir: PathBuf,
    /// Laravel application key, if configured.
    pub app_key: Option<String>,
    /// Public application URL.
    pub app_url: Url,
    /// Whether the deployment requires HTTPS.
    pub force_https: bool,
    /// Application catalog/asset base URL.
    pub app_source: Url,
    /// Whether missing catalog icons may be retrieved from the configured app source.
    pub fetch_catalog_icons: bool,
    /// Whether all profiles may use private and loopback connector destinations.
    pub allow_internal_requests: bool,
    /// Exact hostnames or authorities allowed to forward identity.
    pub trusted_hosts: Vec<String>,
    /// Direct peer IPs or CIDRs allowed to forward identity.
    pub trusted_proxies: Vec<String>,
    /// Whether item visibility is restricted to roles supplied by a trusted proxy.
    pub auth_roles_enable: bool,
    /// Whether new item descriptions are encrypted using APP_KEY.
    pub encrypt_credentials: bool,
    /// Trusted proxy header carrying role names.
    pub trusted_role_header: String,
    /// Delimiter separating trusted proxy role names.
    pub trusted_role_delimiter: String,
    /// Database connection settings.
    pub database: Database,
    /// Explicit nginx cutover override.
    pub allow_unmanaged_nginx: bool,
    /// Opt-in to editing custom JavaScript, reserved for the settings editor.
    pub allow_custom_js: bool,
    /// Operator opt-out of the native HTTPS listener in container mode.
    pub disable_https: bool,
}

impl Config {
    /// Loads `<config_dir>/www/.env` or the current directory's `.env`.
    ///
    /// ```no_run
    /// let config = oxdall::config::Config::load("/config")?;
    /// # Ok::<(), oxdall::OxdallError>(())
    /// ```
    pub fn load(config_dir: impl AsRef<Path>) -> Result<Self> {
        Self::from_sources(config_dir, ".env", env::vars_os())
    }

    /// Loads settings without mutating process environment. A process `FILE__KEY`
    /// wins over a process `KEY`, and both win over the dotenv file.
    ///
    /// ```
    /// use oxdall::config::Config;
    /// let config = Config::from_sources("/config", ".env.example", [("FORCE_HTTPS", "false")])?;
    /// assert!(!config.force_https);
    /// # Ok::<(), oxdall::OxdallError>(())
    /// ```
    pub fn from_sources<K, V>(
        config_dir: impl AsRef<Path>,
        local_env: impl AsRef<Path>,
        process: impl IntoIterator<Item = (K, V)>,
    ) -> Result<Self>
    where
        K: Into<std::ffi::OsString>,
        V: Into<std::ffi::OsString>,
    {
        let config_dir = config_dir.as_ref().to_owned();
        let mounted = config_dir.join("www/.env");
        let file = match fs::File::open(&mounted) {
            Ok(file) => Some(file),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => match fs::File::open(local_env) {
                Ok(file) => Some(file),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(source) => {
                    return Err(OxdallError::ConfigIo {
                        key: ".env".into(),
                        source,
                    });
                }
            },
            Err(source) => {
                return Err(OxdallError::ConfigIo {
                    key: ".env".into(),
                    source,
                });
            }
        };
        let mut values = file.map(parse_dotenv).transpose()?.unwrap_or_default();
        let mut secrets = BTreeMap::new();
        for (key, value) in process {
            let Ok(key) = key.into().into_string() else {
                continue;
            };
            if let Some(name) = key.strip_prefix("FILE__").filter(|name| !name.is_empty()) {
                secrets.insert(name.to_owned(), value.into());
            } else if KNOWN.contains(&key.as_str()) {
                let value = value.into().into_string().map_err(|_| invalid(&key))?;
                values.insert(key, value);
            }
        }
        for (key, secret_file) in secrets {
            let value =
                fs::read_to_string(PathBuf::from(secret_file)).map_err(|source| OxdallError::ConfigIo {
                    key: key.clone(),
                    source,
                })?;
            values.insert(key, value.trim_end_matches(['\r', '\n']).to_owned());
        }
        Self::from_values(config_dir, &values)
    }

    pub(crate) fn from_values(config_dir: PathBuf, values: &BTreeMap<String, String>) -> Result<Self> {
        let get = |key| values.get(key).map(String::as_str);
        let boolean = |key| match get(key).map(str::to_ascii_lowercase).as_deref() {
            None | Some("" | "0" | "false" | "(false)" | "no" | "off") => Ok(false),
            Some("1" | "true" | "(true)" | "yes" | "on") => Ok(true),
            _ => Err(invalid(key)),
        };
        let url = |key, default: &str| {
            let value = get(key).unwrap_or(default);
            let value = if key == "APP_URL" && value.starts_with('/') && !value.starts_with("//") {
                format!("http://localhost{value}")
            } else {
                value.to_owned()
            };
            Url::parse(&value)
                .ok()
                .filter(|url| {
                    matches!(url.scheme(), "http" | "https")
                        && url.host().is_some()
                        && url.username().is_empty()
                        && url.password().is_none()
                        && (key != "APP_URL" || (url.query().is_none() && url.fragment().is_none()))
                })
                .ok_or_else(|| invalid(key))
        };
        let list = |key| {
            get(key)
                .into_iter()
                .flat_map(|value| value.split(','))
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect()
        };
        let database = match get("DB_CONNECTION").unwrap_or("sqlite") {
            "sqlite" => {
                let www = config_dir.join("www");
                let path = match get("DB_DATABASE") {
                    None => www.join("app.sqlite"),
                    Some(value) => {
                        let path = PathBuf::from(value);
                        if value.is_empty() {
                            return Err(invalid("DB_DATABASE"));
                        }
                        if path.is_absolute() || value == ":memory:" {
                            path
                        } else {
                            www.join(path)
                        }
                    }
                };
                let journal_mode = match get("OXDALL_SQLITE_JOURNAL_MODE")
                    .unwrap_or("delete")
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "delete" => SqliteJournalMode::Delete,
                    "truncate" => SqliteJournalMode::Truncate,
                    "persist" => SqliteJournalMode::Persist,
                    "wal" => SqliteJournalMode::Wal,
                    _ => return Err(invalid("OXDALL_SQLITE_JOURNAL_MODE")),
                };
                Database::Sqlite { path, journal_mode }
            }
            "mysql" | "mariadb" => Database::Mysql {
                host: get("DB_HOST").unwrap_or("127.0.0.1").to_owned(),
                port: get("DB_PORT")
                    .unwrap_or("3306")
                    .parse::<u16>()
                    .ok()
                    .filter(|n| *n != 0)
                    .ok_or_else(|| invalid("DB_PORT"))?,
                database: get("DB_DATABASE").unwrap_or("heimdall").to_owned(),
                username: get("DB_USERNAME").unwrap_or("root").to_owned(),
                password: get("DB_PASSWORD").unwrap_or("").to_owned(),
                ssl_mode: match get("DB_SSL_MODE")
                    .unwrap_or("preferred")
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "disabled" => MysqlTlsMode::Disabled,
                    "preferred" => MysqlTlsMode::Preferred,
                    "required" => MysqlTlsMode::Required,
                    "verify_ca" => MysqlTlsMode::VerifyCa,
                    "verify_identity" => MysqlTlsMode::VerifyIdentity,
                    _ => return Err(invalid("DB_SSL_MODE")),
                },
                ssl_ca: get("DB_SSL_CA")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from),
            },
            _ => return Err(invalid("DB_CONNECTION")),
        };
        Ok(Self {
            config_dir,
            app_key: get("APP_KEY").map(str::to_owned),
            app_url: url("APP_URL", "http://localhost")?,
            force_https: boolean("FORCE_HTTPS")?,
            app_source: url("APP_SOURCE", "https://appslist.heimdall.site/")?,
            fetch_catalog_icons: boolean("OXDALL_FETCH_CATALOG_ICONS")?,
            allow_internal_requests: boolean("ALLOW_INTERNAL_REQUESTS")?,
            trusted_hosts: list("TRUSTED_HOSTS"),
            trusted_proxies: list("TRUSTED_PROXIES"),
            auth_roles_enable: boolean("AUTH_ROLES_ENABLE")?,
            encrypt_credentials: boolean("OXDALL_ENCRYPT_CREDENTIALS")?,
            trusted_role_header: get("AUTH_ROLES_HEADER").unwrap_or("remote-groups").to_owned(),
            trusted_role_delimiter: get("AUTH_ROLES_DELIMITER")
                .filter(|v| !v.is_empty())
                .unwrap_or(",")
                .to_owned(),
            database,
            allow_unmanaged_nginx: boolean("OXDALL_ALLOW_UNMANAGED_NGINX")?,
            allow_custom_js: boolean("OXDALL_ALLOW_CUSTOM_JS")?,
            disable_https: boolean("OXDALL_DISABLE_HTTPS")?,
        })
    }
}

pub(crate) fn parse_dotenv(input: impl std::io::Read) -> Result<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    for pair in dotenvy::from_read_iter(input) {
        let (key, value) = pair.map_err(|_| invalid(".env"))?;
        values.entry(key).or_insert(value);
    }
    Ok(values)
}

fn invalid(key: &str) -> OxdallError {
    OxdallError::InvalidConfig { key: key.into() }
}

pub(crate) const KNOWN: &[&str] = &[
    "APP_KEY",
    "APP_URL",
    "FORCE_HTTPS",
    "APP_SOURCE",
    "ALLOW_INTERNAL_REQUESTS",
    "TRUSTED_HOSTS",
    "TRUSTED_PROXIES",
    "AUTH_ROLES_ENABLE",
    "AUTH_ROLES_HEADER",
    "AUTH_ROLES_DELIMITER",
    "DB_CONNECTION",
    "DB_DATABASE",
    "DB_HOST",
    "DB_PORT",
    "DB_USERNAME",
    "DB_PASSWORD",
    "DB_SSL_MODE",
    "DB_SSL_CA",
    "OXDALL_ENCRYPT_CREDENTIALS",
    "OXDALL_ALLOW_UNMANAGED_NGINX",
    "OXDALL_ALLOW_CUSTOM_JS",
    "OXDALL_DISABLE_HTTPS",
    "OXDALL_SQLITE_JOURNAL_MODE",
    "OXDALL_FETCH_CATALOG_ICONS",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotenv_and_file_secrets_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("www")).unwrap();
        fs::write(
            root.join("www/.env"),
            "APP_KEY=dotenv\nAPP_URL=https://dashboard.example\nFORCE_HTTPS=true\n",
        )
        .unwrap();
        fs::write(root.join("local.env"), "APP_URL=https://local.example\n").unwrap();
        let secret = root.join("secret");
        fs::write(&secret, " secret value \r\n\n").unwrap();
        let config = Config::from_sources(
            root,
            root.join("local.env"),
            [
                ("APP_KEY", "process"),
                ("FILE__APP_KEY", secret.to_str().unwrap()),
                ("FORCE_HTTPS", "false"),
            ],
        )
        .unwrap();
        assert_eq!(config.app_key.as_deref(), Some(" secret value "));
        assert_eq!(config.app_url.host_str(), Some("dashboard.example"));
        assert!(!config.force_https);
        assert!(
            matches!(config.database, Database::Sqlite { path, journal_mode: SqliteJournalMode::Delete } if path == root.join("www/app.sqlite"))
        );
        assert!(matches!(
            Config::from_sources(root, ".env", [("FILE__DB_PASSWORD", "does-not-exist")]),
            Err(OxdallError::ConfigIo { .. })
        ));
        fs::remove_file(root.join("www/.env")).unwrap();
        assert_eq!(
            Config::from_sources(
                root,
                root.join("local.env"),
                [("DB_CONNECTION", "mysql"), ("DB_PORT", "3307")]
            )
            .unwrap()
            .app_url
            .host_str(),
            Some("local.example")
        );
    }
    #[test]
    fn mysql_ssl_modes_and_ca_are_explicit() {
        let dir = tempfile::tempdir().unwrap();
        let config = |entries: &[(&str, &str)]| {
            Config::from_sources(
                dir.path(),
                dir.path().join(".env"),
                std::iter::once(("DB_CONNECTION", "mysql")).chain(entries.iter().copied()),
            )
        };
        assert!(matches!(
            config(&[]).unwrap().database,
            Database::Mysql {
                ssl_mode: MysqlTlsMode::Preferred,
                ssl_ca: None,
                ..
            }
        ));
        for (name, expected) in [
            ("disabled", MysqlTlsMode::Disabled),
            ("preferred", MysqlTlsMode::Preferred),
            ("required", MysqlTlsMode::Required),
            ("verify_ca", MysqlTlsMode::VerifyCa),
            ("verify_identity", MysqlTlsMode::VerifyIdentity),
        ] {
            let config = config(&[("DB_SSL_MODE", name), ("DB_SSL_CA", "/certs/my CA.pem")]).unwrap();
            assert!(
                matches!(config.database, Database::Mysql { ssl_mode, ssl_ca: Some(path), .. }
                if ssl_mode == expected && path == Path::new("/certs/my CA.pem"))
            );
        }
        assert!(matches!(config(&[("DB_SSL_MODE", "invalid")]),
            Err(OxdallError::InvalidConfig { key }) if key == "DB_SSL_MODE"));
    }
}
