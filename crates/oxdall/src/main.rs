//! Oxdall command-line entry point.

use std::{path::PathBuf, process::ExitCode};

use oxdall::{OxdallError, Result, config::Config, data::OxdallDb};

type CliResult<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oxdall: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> CliResult<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let root = std::env::var_os("OXDALL_CONFIG_DIR").map_or_else(|| PathBuf::from("/config"), PathBuf::from);
    match args.as_slice() {
        [] => usage(),
        [arg] if arg == "--version" || arg == "-V" => println!("oxdall {}", oxdall::version()),
        [arg] if arg == "--help" || arg == "-h" => usage(),
        #[cfg(unix)]
        [arg] if arg == "--healthcheck" => return healthcheck(&root),
        [arg] if arg == "serve" || arg == "inspect-db" => {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?
                .block_on(run_native(root, arg == "inspect-db"))?;
        }
        #[cfg(unix)]
        [arg, options @ ..] if arg == "serve" => return run_container(root, options, &args),
        _ => return Err(invalid("command (see oxdall --help)").into()),
    }
    Ok(())
}

fn invalid(key: &str) -> OxdallError {
    OxdallError::InvalidConfig { key: key.into() }
}

#[cfg(unix)]
fn run_container(
    mut root: PathBuf,
    mut options: &[std::ffi::OsString],
    args: &[std::ffi::OsString],
) -> CliResult<()> {
    use std::{net::SocketAddr, os::unix::process::CommandExt as _, process::Command};

    let mut container = false;
    let mut http = SocketAddr::from(([0, 0, 0, 0], 80));
    let mut https = SocketAddr::from(([0, 0, 0, 0], 443));
    let address = |arg: &std::ffi::OsStr, name| {
        arg.to_str()
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| invalid(name))
    };
    while let [flag, rest @ ..] = options {
        options = rest;
        if flag == "--container" {
            container = true;
            continue;
        }
        let [value, rest @ ..] = options else {
            return Err(invalid("serve option (see oxdall --help)").into());
        };
        options = rest;
        match flag.to_str() {
            Some("--config-dir") if !value.is_empty() => root = PathBuf::from(value),
            Some("--http-addr") => http = address(value, "--http-addr")?,
            Some("--https-addr") => https = address(value, "--https-addr")?,
            _ => return Err(invalid("serve option (see oxdall --help)").into()),
        }
    }
    if !container {
        return Err(invalid("serve options require --container").into());
    }
    let startup = oxdall::container::Bootstrap::prepare(root)?;
    if std::env::var_os("TZ").as_deref() != Some(std::ffi::OsStr::new(startup.timezone())) {
        // Start with the resolved TZ without mutating the process environment.
        return Err(Command::new(std::env::current_exe()?)
            .args(args)
            .env("TZ", startup.timezone())
            .exec()
            .into());
    }
    startup.serve(http, https)?;
    Ok(())
}

#[cfg(unix)]
fn healthcheck(root: &std::path::Path) -> CliResult<()> {
    use std::{
        io::{BufRead as _, BufReader, Read as _, Write as _},
        net::TcpStream,
        time::Duration,
    };

    let prefix = Config::load(root)?
        .app_url
        .path()
        .trim_end_matches('/')
        .to_owned();
    let timeout = Duration::from_secs(2);
    let mut stream = TcpStream::connect_timeout(&([127, 0, 0, 1], 80).into(), timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    write!(
        stream,
        "GET {prefix}/health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )?;
    let mut status = String::new();
    BufReader::new(stream.take(128)).read_line(&mut status)?;
    if matches!(status.split_ascii_whitespace().nth(1), Some("200" | "401")) {
        return Ok(());
    }
    Err(std::io::Error::other("unhealthy HTTP listener").into())
}

async fn run_native(root: PathBuf, inspect: bool) -> Result<()> {
    let config = Config::load(&root)?;
    if inspect {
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
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await?;
    Ok(())
}

fn usage() {
    println!(
        "Usage: oxdall <serve|inspect-db|--version>\n       oxdall serve --container [--config-dir DIR] [--http-addr ADDR] [--https-addr ADDR]\n\nOXDALL_CONFIG_DIR defaults to /config. Plain serve uses OXDALL_BIND (default 127.0.0.1:8080)."
    );
}
