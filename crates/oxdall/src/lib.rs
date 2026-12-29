//! Oxdall's database and HTTP foundation for a Heimdall 2.8.5 cutover.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod apps;
pub mod config;
#[cfg(unix)]
pub mod container;
pub mod data;
pub mod i18n;
mod media;
pub mod nginx_gate;
pub mod parsers;
mod search;
pub mod web;

/// Errors from loading configuration or opening a Heimdall volume.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum OxdallError {
    /// A configured value was invalid; its contents are intentionally not included.
    #[error("invalid configuration for {key}")]
    InvalidConfig {
        /// The environment variable or input name.
        key: String,
    },
    /// An environment or secret file could not be read.
    #[error("could not load configuration for {key}: {source}")]
    ConfigIo {
        /// The environment variable or input name.
        key: String,
        /// Filesystem failure.
        source: std::io::Error,
    },
    /// Database operation failed.
    #[error("database operation failed: {0}")]
    Database(#[from] sqlx::Error),
    /// Database connection failed, without echoing connection settings.
    #[error("could not connect to the configured database")]
    DatabaseConnect,
    /// This build does not have the MySQL driver enabled.
    #[error("MySQL support requires the mysql Cargo feature")]
    MysqlDisabled,
    /// The existing schema is not an initialized Heimdall 2.8.5 schema.
    #[error("incompatible Heimdall database: {0}")]
    IncompatibleDatabase(&'static str),
    /// An nginx access boundary could not be translated safely.
    #[error(
        "unmanaged nginx access control in {path}: {reason}. Move access control to a reverse proxy or explicitly set OXDALL_ALLOW_UNMANAGED_NGINX=true"
    )]
    UnmanagedNginxAccessControl {
        /// File at which the policy could not be decided.
        path: std::path::PathBuf,
        /// Non-secret diagnostic.
        reason: &'static str,
    },
    /// An encrypted item description could not be authenticated or decoded.
    #[error("could not process encrypted item description")]
    CredentialEnvelope,
    /// Secure random generation failed.
    #[error("could not initialize secure randomness")]
    Randomness,
    /// Filesystem or listener operation failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// A translation dictionary is invalid.
    #[error("invalid translation dictionary: {0}")]
    Translation(#[from] serde_json::Error),
}

/// Result returned by Oxdall operations.
pub type Result<T> = std::result::Result<T, OxdallError>;

/// The version of the installed Oxdall binary and library.
///
/// ```
/// assert!(!oxdall::version().is_empty());
/// ```
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn within_xml_namespace_limit(xml: &str) -> bool {
    xml.matches("xmlns").nth(256).is_none()
}
