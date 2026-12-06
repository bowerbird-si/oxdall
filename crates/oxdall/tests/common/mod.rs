use std::path::Path;

use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};

pub const POPULATED: &str = include_str!("../fixtures/populated.sql");
pub const EDITOR_PASSWORD: &str = "fixture-editor-password";

pub async fn direct(path: &Path) -> SqlitePool {
    SqlitePoolOptions::new()
        .connect_with(SqliteConnectOptions::new().filename(path))
        .await
        .unwrap()
}

pub async fn prepare(path: &Path) -> SqlitePool {
    use oxdall::{config::Database, data::OxdallDb};
    if let Some(snapshot) = std::env::var_os("TEST_HEIMDALL_SQLITE_FIXTURE") {
        std::fs::copy(snapshot, path).unwrap();
    } else {
        drop(OxdallDb::connect(&Database::sqlite(path)).await.unwrap());
        let pool = direct(path).await;
        sqlx::raw_sql(POPULATED).execute(&pool).await.unwrap();
        let hash = bcrypt::hash_with_salt(EDITOR_PASSWORD, 4, [19; 16])
            .unwrap()
            .format_for_version(bcrypt::Version::TwoY);
        sqlx::query("UPDATE users SET password = ? WHERE id = 2")
            .bind(hash)
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }
    direct(path).await
}
