//! Oxdall command-line entry point.

use std::{path::PathBuf, process::ExitCode};

use oxdall::{OxdallError, Result, config::Config, data::OxdallDb};

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oxdall: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let command = if let [arg] = args.as_slice() {
        arg.to_str()
    } else {
        None
    };
    match command {
        Some("--version" | "-V") => {
            println!("oxdall {}", oxdall::version());
            return Ok(());
        }
        Some("--help" | "-h") if args.len() == 1 => {
            usage();
            return Ok(());
        }
        None if args.is_empty() => {
            usage();
            return Ok(());
        }
        Some("inspect-db" | "serve") => (),
        _ => {
            return Err(OxdallError::InvalidConfig {
                key: "command (see oxdall --help)".into(),
            });
        }
    }
    let root = std::env::var_os("OXDALL_CONFIG_DIR").map_or_else(|| PathBuf::from("/config"), PathBuf::from);
    let config = Config::load(&root)?;
    if command == Some("inspect-db") {
        let db = OxdallDb::open_existing(&config.database).await?;
        let (items, users) = db.health_counts().await?;
        println!(
            "{}",
            serde_json::json!({
                "version": "2.8.5", "items": items, "users": users,
                "migrations": db.migration_ledger().await?,
                "pending_jobs": db.inspect_pending_jobs().await?,
                "failed_jobs": db.inspect_failed_jobs().await?,
            })
        );
        return Ok(());
    }
    if config.force_https {
        return Err(OxdallError::InvalidConfig {
            key: "FORCE_HTTPS (M0 does not serve native TLS; use a reverse proxy)".into(),
        });
    }
    if let oxdall::config::Database::Sqlite { path, .. } = &config.database
        && path.starts_with(root.join("www"))
    {
        std::fs::create_dir_all(root.join("www"))?;
    }
    let db = OxdallDb::connect(&config.database).await?;
    let router = oxdall::web::router(config, db)?;
    let bind = std::env::var("OXDALL_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let address: std::net::SocketAddr = bind.parse().map_err(|_| OxdallError::InvalidConfig {
        key: "OXDALL_BIND".into(),
    })?;
    let listener = tokio::net::TcpListener::bind(address).await?;
    eprintln!("oxdall listening on {}", listener.local_addr()?);
    axum::serve(listener, router).await?;
    Ok(())
}

fn usage() {
    println!(
        "Usage: oxdall <serve|inspect-db|--version>\n\nOXDALL_CONFIG_DIR defaults to /config. OXDALL_BIND defaults to 127.0.0.1:8080."
    );
}
