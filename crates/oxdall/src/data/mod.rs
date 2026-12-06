//! SQLx repositories for Heimdall's 13 application tables.
//!
//! The schema and PHP migration ledger are installed only into an empty database.
//! An existing database is checked in place and never reseeded or migrated.

use std::{path::Path, str::FromStr, time::Duration};

use sqlx::{
    AnyPool,
    any::{AnyConnectOptions, AnyPoolOptions},
};
use url::Url;

use crate::{OxdallError, Result, config::Database};

mod credentials;
pub(crate) mod dashboard;
pub(crate) use credentials::app_key;
mod repositories;
pub(crate) use dashboard::ItemWrite;
#[doc(inline)]
pub use repositories::*;

#[derive(Clone, Copy)]
enum Backend {
    Sqlite,
    #[cfg(feature = "mysql")]
    Mysql,
}

/// An initialized, version-checked Heimdall store.
///
/// ```no_run
/// # async fn example() -> oxdall::Result<()> {
/// let db = oxdall::data::OxdallDb::connect(&oxdall::config::Database::sqlite(":memory:")).await?;
/// assert!(db.item(0).await?.is_some());
/// # Ok(()) }
/// ```
#[derive(Clone)]
pub struct OxdallDb {
    pub(crate) pool: AnyPool,
    backend: Backend,
    credentials: credentials::Credentials,
}

const TABLES: &[&str] = &[
    "items",
    "item_tag",
    "users",
    "password_reset_tokens",
    "settings",
    "setting_groups",
    "setting_user",
    "applications",
    "jobs",
    "failed_jobs",
    "cache",
    "cache_locks",
    "migrations",
];
const SEED: &str = include_str!("seed.sql");

impl OxdallDb {
    /// Opens a database and initializes it if it is empty.
    pub async fn connect(config: &Database) -> Result<Self> {
        Self::open(config, false).await
    }

    /// Opens only a pre-existing, compatible database. SQLite is opened read-only.
    pub async fn open_existing(config: &Database) -> Result<Self> {
        Self::open(config, true).await
    }

    /// Configures read and write encryption for enhanced app descriptions.
    /// The same Laravel `APP_KEY` is needed to read existing Oxdall envelopes
    /// even if encryption for new writes has been disabled.
    ///
    /// ```no_run
    /// # async fn example() -> oxdall::Result<()> {
    /// let config = oxdall::config::Config::load("/config")?;
    /// let db = oxdall::data::OxdallDb::connect(&config.database).await?
    ///     .with_credentials(&config)?;
    /// # Ok(()) }
    /// ```
    pub fn with_credentials(mut self, config: &crate::config::Config) -> Result<Self> {
        self.credentials = credentials::Credentials::from_config(config)?;
        Ok(self)
    }

    fn decode_item(&self, mut item: Item) -> Result<Item> {
        item.description = item
            .description
            .map(|value| self.credentials.read(value))
            .transpose()?;
        Ok(item)
    }

    async fn open(config: &Database, inspect: bool) -> Result<Self> {
        sqlx::any::install_default_drivers();
        let db = match config {
            Database::Sqlite { path, journal_mode } => {
                let (url, memory) = sqlite_url(path, inspect)?;
                if !inspect && !memory {
                    let mut options = std::fs::OpenOptions::new();
                    options.write(true).create_new(true);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::OpenOptionsExt as _;
                        options.mode(0o600);
                    }
                    match options.open(path) {
                        Ok(_) => (),
                        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
                        Err(error) => return Err(error.into()),
                    }
                }

                // Journal mode comes only from the typed SQLx enum, never a request string.
                let mode = format!("PRAGMA journal_mode = {journal_mode:?}");
                let options = AnyConnectOptions::from_str(url.as_str())?;
                let pool = AnyPoolOptions::new()
                    .max_connections(if memory { 1 } else { 4 })
                    .acquire_timeout(Duration::from_secs(65))
                    .after_connect(move |conn, _| {
                        let mode = mode.clone();
                        Box::pin(async move {
                            sqlx::query("PRAGMA foreign_keys = ON")
                                .execute(&mut *conn)
                                .await?;
                            sqlx::query("PRAGMA busy_timeout = 60000")
                                .execute(&mut *conn)
                                .await?;
                            if !inspect && !memory {
                                sqlx::query(sqlx::AssertSqlSafe(mode)).execute(conn).await?;
                            }
                            Ok(())
                        })
                    })
                    .connect_with(options)
                    .await
                    .map_err(|_| OxdallError::DatabaseConnect)?;
                Self {
                    pool,
                    credentials: credentials::Credentials::default(),
                    backend: Backend::Sqlite,
                }
            }
            #[cfg(not(feature = "mysql"))]
            Database::Mysql { .. } => return Err(OxdallError::MysqlDisabled),
            #[cfg(feature = "mysql")]
            Database::Mysql {
                host,
                port,
                database,
                username,
                password,
                ssl_mode,
                ssl_ca,
            } => {
                let mut url = Url::parse("mysql://localhost").map_err(|_| OxdallError::DatabaseConnect)?;
                url.set_host(Some(host))
                    .map_err(|_| OxdallError::DatabaseConnect)?;
                url.set_port(Some(*port))
                    .map_err(|_| OxdallError::DatabaseConnect)?;
                url.set_username(username)
                    .map_err(|_| OxdallError::DatabaseConnect)?;
                url.set_password(Some(password))
                    .map_err(|_| OxdallError::DatabaseConnect)?;
                // SQLx uses one path segment as the database name.
                url.path_segments_mut()
                    .map_err(|_| OxdallError::DatabaseConnect)?
                    .clear()
                    .push(database);
                url.query_pairs_mut().append_pair("ssl-mode", ssl_mode.as_str());
                if let Some(ca) = ssl_ca {
                    let ca = ca.to_str().ok_or(OxdallError::DatabaseConnect)?;
                    url.query_pairs_mut().append_pair("ssl-ca", ca);
                }
                let options =
                    AnyConnectOptions::from_str(url.as_str()).map_err(|_| OxdallError::DatabaseConnect)?;
                let pool = AnyPoolOptions::new()
                    .max_connections(4)
                    .connect_with(options)
                    .await
                    .map_err(|_| OxdallError::DatabaseConnect)?;
                Self {
                    pool,
                    credentials: credentials::Credentials::default(),
                    backend: Backend::Mysql,
                }
            }
        };
        if !inspect {
            db.init_if_empty().await?;
        }
        db.verify_schema().await?;
        Ok(db)
    }

    async fn init_if_empty(&self) -> Result<()> {
        match self.backend {
            Backend::Sqlite => {
                let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
                let count = sqlx::query_scalar::<_, i64>(
                    "SELECT COUNT(*) FROM sqlite_schema WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%'",
                ).fetch_one(&mut *tx).await?;
                if count == 0 {
                    run_sql(&mut tx, include_str!("sqlite.sql")).await?;
                    run_sql(&mut tx, SEED).await?;
                }
                tx.commit().await?;
            }
            #[cfg(feature = "mysql")]
            Backend::Mysql => self.init_mysql().await?,
        }
        Ok(())
    }

    #[cfg(feature = "mysql")]
    async fn init_mysql(&self) -> Result<()> {
        // The lock is scoped to this connection and database. Close the connection
        // on drop so an error or cancellation cannot leave it held in the pool.
        let mut conn = self.pool.acquire().await?.detach();
        let locked = sqlx::query_scalar::<_, Option<i64>>(
            "SELECT GET_LOCK(SHA2(CONCAT('oxdall-init:', DATABASE()), 256), 60) + 0",
        )
        .fetch_one(&mut conn)
        .await?;
        if locked != Some(1) {
            return Err(OxdallError::IncompatibleDatabase(
                "could not lock schema for initialization",
            ));
        }
        let count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = DATABASE()",
        )
        .fetch_one(&mut conn)
        .await?;
        if count == 0 {
            sqlx::query("SET SESSION sql_mode = CONCAT_WS(',', NULLIF(@@SESSION.sql_mode, ''), 'NO_AUTO_VALUE_ON_ZERO,NO_BACKSLASH_ESCAPES')")
                .execute(&mut conn).await?;
            // MySQL DDL commits implicitly. An interrupted partial installation is
            // rejected on restart and must be restored rather than guessed at.
            run_sql(&mut conn, include_str!("mysql.sql")).await?;
            let mut tx = conn.begin().await?;
            run_sql(&mut tx, SEED).await?;
            tx.commit().await?;
        }
        conn.close().await?;
        Ok(())
    }

    async fn verify_schema(&self) -> Result<()> {
        let table_sql = match self.backend {
            Backend::Sqlite => "SELECT name FROM sqlite_schema WHERE type = 'table'",
            #[cfg(feature = "mysql")]
            Backend::Mysql => {
                "SELECT table_name FROM information_schema.tables WHERE table_schema = DATABASE() AND table_type = 'BASE TABLE'"
            }
        };
        let names = sqlx::query_scalar::<_, String>(table_sql)
            .fetch_all(&self.pool)
            .await?;
        if !TABLES.iter().all(|table| names.iter().any(|name| name == table)) {
            return Err(OxdallError::IncompatibleDatabase(
                "one or more required tables are missing",
            ));
        }
        let ledger = self.migration_ledger().await?;
        let missing = include_str!("ledger.txt")
            .lines()
            .any(|name| !ledger.iter().any(|entry| entry.migration == name));
        if missing {
            return Err(OxdallError::IncompatibleDatabase(
                "a required Heimdall migration is missing",
            ));
        }
        let value = sqlx::query_scalar::<_, Option<String>>(
            "SELECT value FROM settings WHERE id = 1 AND `key` = 'version' AND `system` = 1",
        )
        .fetch_optional(&self.pool)
        .await?
        .flatten();
        if value.as_deref() != Some("2.8.5") {
            return Err(OxdallError::IncompatibleDatabase("system version is not 2.8.5"));
        }
        let root = self.item(0).await?;
        if !root.is_some_and(|item| item.kind == 1 && item.user_id == 0) {
            return Err(OxdallError::IncompatibleDatabase(
                "root tag id 0 is missing or invalid",
            ));
        }
        Ok(())
    }
}

fn sqlite_url(path: &Path, inspect: bool) -> Result<(Url, bool)> {
    let memory = path == Path::new(":memory:");
    if memory {
        return Ok((
            Url::parse("sqlite::memory:").map_err(|_| OxdallError::DatabaseConnect)?,
            true,
        ));
    }
    let absolute = std::path::absolute(path)?;
    let url = Url::from_file_path(absolute).map_err(|_| OxdallError::DatabaseConnect)?;
    // SQLx SQLite strips a sqlite scheme and percent-decodes the file path.
    let mut url =
        Url::parse(&format!("sqlite://{}", url.path())).map_err(|_| OxdallError::DatabaseConnect)?;
    url.query_pairs_mut()
        .append_pair("mode", if inspect { "ro" } else { "rwc" });
    Ok((url, false))
}

#[cfg(feature = "mysql")]
use sqlx::Connection as _;

async fn run_sql(conn: &mut sqlx::AnyConnection, statements: &'static str) -> Result<()> {
    // All statements are compile-time assets. The asset strings never contain
    // semicolons in data values (the seed inserts JSON with parameter-free literals).
    for statement in statements.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        sqlx::query(statement).execute(&mut *conn).await?;
    }
    Ok(())
}
