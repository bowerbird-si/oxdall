//! Boot the Oxdall router with a fresh in-memory store and check its health.

use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use oxdall::{config::Config, data::OxdallDb};
use tower::ServiceExt as _;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let config = Config::from_sources(
        directory.path(),
        directory.path().join(".env"),
        [("DB_DATABASE", ":memory:")],
    )?;
    let db = OxdallDb::connect(&config.database).await?;
    let app = oxdall::web::router(config, db)?;
    let response = app
        .oneshot(Request::builder().uri("/health").body(Body::empty())?)
        .await?;
    let body = to_bytes(response.into_body(), 4096).await?;
    println!("{}", std::str::from_utf8(&body)?);
    Ok(())
}
