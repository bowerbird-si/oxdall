//! Schema, repositories and non-destructive cutover checks.

#[cfg(test)]
mod common;

use oxdall::{
    config::Database,
    data::{OxdallDb, SettingOverride},
};
use serde_json::Value;

#[tokio::test]
async fn sqlite_fresh_seed() {
    let dir = tempfile::tempdir().unwrap();
    // A real path with URL metacharacters must not be interpreted as query or URI syntax.
    let path = dir.path().join("fresh ##?.sqlite");
    let db = OxdallDb::connect(&Database::sqlite(&path)).await.unwrap();
    let conn = common::direct(&path).await;
    let contract: Value = serde_json::from_str(include_str!("fixtures/database.json")).unwrap();
    let expected = &contract["cases"][0];
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
    )
    .fetch_one(&conn)
    .await
    .unwrap();
    assert_eq!(count, expected["tables"].as_i64().unwrap());
    assert_eq!(
        db.migration_ledger().await.unwrap().len() as u64,
        expected["migration_count"].as_u64().unwrap()
    );
    let root = db.item(0).await.unwrap().unwrap();
    assert_eq!(
        (
            root.id,
            root.title.as_str(),
            root.url.as_str(),
            root.kind,
            root.user_id,
            root.pinned,
            root.order
        ),
        (0, "app.dashboard", "", 1, 0, false, 0)
    );
    let admin = db.user(1).await.unwrap().unwrap();
    assert_eq!(
        (admin.username.as_str(), admin.email.as_str(), admin.password),
        ("admin", "admin@test.com", None)
    );
    let settings = db.settings().await.unwrap();
    assert_eq!(settings.len() as u64, expected["settings"].as_u64().unwrap());
    assert_eq!(
        settings.iter().map(|setting| setting.id).collect::<Vec<_>>(),
        (1..=5).chain(7..=16).collect::<Vec<_>>()
    );
    assert!(settings.iter().all(|setting| setting.order == "0"));
    assert_eq!(settings[0].value.as_deref(), Some("2.8.5"));
    assert_eq!(
        db.setting_groups()
            .await
            .unwrap()
            .iter()
            .map(|group| group.order)
            .collect::<Vec<_>>(),
        [0, 1, 2, 3]
    );
    assert!(
        db.attach_tag(999, 0).await.is_err(),
        "SQLite foreign keys enabled"
    );
    let journal: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&conn)
        .await
        .unwrap();
    assert_eq!(journal, "delete");
    assert_eq!(db.health_counts().await.unwrap(), (0, 1));
}

#[tokio::test]
async fn sqlite_populated_cutover_preserves_legacy_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("heimdall.sqlite");
    let database = Database::sqlite(&path);
    let conn = common::prepare(&path).await;
    let hash: String = sqlx::query_scalar("SELECT password FROM users WHERE id = 2")
        .fetch_one(&conn)
        .await
        .unwrap();
    assert!(hash.starts_with("$2y$") && bcrypt::verify(common::EDITOR_PASSWORD, &hash).unwrap());
    let db = OxdallDb::connect(&database).await.unwrap();
    let contract: Value = serde_json::from_str(include_str!("fixtures/database.json")).unwrap();
    let expected = &contract["cases"][1];
    assert_eq!(
        db.health_counts().await.unwrap(),
        (
            expected["live_tiles"].as_i64().unwrap(),
            expected["users"].as_i64().unwrap()
        )
    );
    assert_eq!(db.item(0).await.unwrap().unwrap().kind, 1);
    assert!(db.item(11).await.unwrap().is_none());
    let shared = db
        .visible_items(3)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.id == 10)
        .unwrap();
    assert_eq!(shared.user_id, 0);
    assert!(db.rename_item(10, "Renamed tile").await.unwrap());
    let renamed = db.item(10).await.unwrap().unwrap();
    assert_eq!(renamed.title, "Renamed tile");
    assert_eq!(renamed.description, shared.description);
    let edges = db.item_tags(10).await.unwrap();
    assert_eq!(edges.len(), 2);
    assert_eq!(edges[0].created_at.as_deref(), Some("2026-01-01 01:02:03"));
    assert_eq!(edges[1].updated_at.as_deref(), Some("2026-01-05 01:02:03"));
    assert_eq!(
        db.setting_override(10, 2).await.unwrap(),
        SettingOverride::Set(Some(String::new()))
    );
    assert_eq!(db.effective_setting(10, 2).await.unwrap().as_deref(), Some(""));
    assert_eq!(
        db.setting_override(10, 3).await.unwrap(),
        SettingOverride::Inherit
    );
    assert_eq!(
        db.effective_setting(10, 3).await.unwrap().as_deref(),
        Some("base for absent rows")
    );
    db.set_setting_override(10, 2, None).await.unwrap();
    assert_eq!(
        db.setting_override(10, 2).await.unwrap(),
        SettingOverride::Set(None)
    );
    db.remove_setting_override(10, 2).await.unwrap();
    assert_eq!(
        db.effective_setting(10, 2).await.unwrap().as_deref(),
        Some("base for absent rows")
    );
    assert_eq!(db.user(2).await.unwrap().unwrap().password, Some(hash));
    assert_eq!(
        db.application("local").await.unwrap().unwrap().sha.as_deref(),
        Some("local-revision")
    );
    assert_eq!(db.migration_ledger().await.unwrap()[19].batch, 7);
    assert_eq!(db.inspect_pending_jobs().await.unwrap()[0].attempts, 2);
    assert_eq!(db.inspect_failed_jobs().await.unwrap()[0].queue, "default");
    assert_eq!(db.reset_tokens("fixture@example.test").await.unwrap().len(), 1);
    assert_eq!(db.cache_entry("sample").await.unwrap().unwrap().value, "opaque");
    assert_eq!(
        db.cache_lock("sample").await.unwrap().unwrap().owner,
        "original-owner"
    );
    let read_only = OxdallDb::open_existing(&database).await.unwrap();
    assert!(read_only.rename_item(10, "must fail").await.is_err());
    sqlx::query("UPDATE settings SET value = '2.8.6' WHERE id = 1")
        .execute(&conn)
        .await
        .unwrap();
    assert!(matches!(
        OxdallDb::connect(&database).await,
        Err(oxdall::OxdallError::IncompatibleDatabase(_))
    ));
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE id = 1")
            .fetch_one(&conn)
            .await
            .unwrap(),
        "2.8.6"
    );
}

#[cfg(feature = "mysql")]
#[tokio::test]
async fn mysql_schema_and_repositories() {
    let Ok(source) = std::env::var("TEST_MYSQL_URL") else {
        return;
    };
    let mut url = url::Url::parse(&source).unwrap();
    let pool = sqlx::MySqlPool::connect(&source).await.unwrap();
    let base = url.path().trim_start_matches('/');
    // Use a new schema if permissions allow it, otherwise the dedicated empty
    // service database supplied by kit CI. Never clear a caller's database.
    let temporary = format!("oxdall_test_{}", std::process::id());
    let empty = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = DATABASE()",
    )
    .fetch_one(&pool)
    .await
    .unwrap()
        == 0;
    let schema = if empty {
        base.to_owned()
    } else {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE `{temporary}`")))
            .execute(&pool)
            .await
            .unwrap();
        temporary.clone()
    };
    url.set_path(&schema);
    let database = Database::Mysql {
        host: url.host_str().unwrap().to_owned(),
        port: url.port().unwrap_or(3306),
        database: schema.clone(),
        username: url.username().to_owned(),
        password: url.password().unwrap_or("").to_owned(),
        ssl_mode: Default::default(),
        ssl_ca: None,
    };
    let db = OxdallDb::connect(&database).await.unwrap();
    let raw = sqlx::MySqlPool::connect(url.as_str()).await.unwrap();
    assert_eq!(db.health_counts().await.unwrap(), (0, 1));
    assert_eq!(db.item(0).await.unwrap().unwrap().user_id, 0);
    assert_eq!(db.settings().await.unwrap().len(), 15);
    sqlx::raw_sql(common::POPULATED).execute(&raw).await.unwrap();
    let reopened = OxdallDb::connect(&database).await.unwrap();
    assert_eq!(reopened.inspect_pending_jobs().await.unwrap()[0].attempts, 2);
    assert_eq!(reopened.migration_ledger().await.unwrap()[19].batch, 7);
    assert_eq!(reopened.item_tags(10).await.unwrap().len(), 2);
    assert_eq!(
        reopened.application("local").await.unwrap().unwrap().name,
        "A private installation"
    );
    let item = reopened
        .insert_tile("Another app", "https://example.test", 0, None, Some("raw"))
        .await
        .unwrap();
    assert!(reopened.rename_item(item, "Renamed").await.unwrap());
    assert_eq!(
        reopened.item(item).await.unwrap().unwrap().description.as_deref(),
        Some("raw")
    );
    reopened
        .set_setting_override(10, 2, Some("override"))
        .await
        .unwrap();
    assert_eq!(
        reopened.effective_setting(10, 2).await.unwrap().as_deref(),
        Some("override")
    );
    raw.close().await;
    if schema == temporary {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP DATABASE `{temporary}`")))
            .execute(&pool)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn credential_encryption_writes_envelopes_and_reads_legacy_json() {
    use oxdall::config::Config;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("credentials.sqlite");
    let plain = OxdallDb::connect(&Database::sqlite(&path)).await.unwrap();
    let value = r#"{"api_key":"synthetic"}"#;
    let legacy = plain
        .insert_tile("Legacy", "https://example.test", 1, None, Some(value))
        .await
        .unwrap();
    let config = Config::from_sources(
        dir.path(),
        dir.path().join(".env"),
        [
            ("APP_KEY", "base64:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="),
            ("OXDALL_ENCRYPT_CREDENTIALS", "true"),
        ],
    )
    .unwrap();
    let encrypted = plain.clone().with_credentials(&config).unwrap();
    assert_eq!(
        encrypted
            .item(legacy)
            .await
            .unwrap()
            .unwrap()
            .description
            .as_deref(),
        Some(value)
    );
    let first = encrypted
        .insert_tile("First", "https://example.test", 1, None, Some(value))
        .await
        .unwrap();
    let second = encrypted
        .insert_tile("Second", "https://example.test", 1, None, Some(value))
        .await
        .unwrap();
    let raw = common::direct(&path).await;
    let stored: Vec<String> =
        sqlx::query_scalar("SELECT description FROM items WHERE id IN (?, ?, ?) ORDER BY id")
            .bind(legacy)
            .bind(first)
            .bind(second)
            .fetch_all(&raw)
            .await
            .unwrap();
    assert_eq!(stored[0], value);
    assert!(
        stored[1..]
            .iter()
            .all(|row| row.starts_with("oxdall:v1:") && !row.contains("synthetic"))
    );
    assert_ne!(stored[1], stored[2]);
    assert!(
        encrypted
            .visible_items(1)
            .await
            .unwrap()
            .iter()
            .filter(|item| item.id != 0)
            .all(|item| item.description.as_deref() == Some(value))
    );
    assert!(matches!(
        plain.item(first).await,
        Err(oxdall::OxdallError::CredentialEnvelope)
    ));
    let mut decrypt_only = config;
    decrypt_only.encrypt_credentials = false;
    assert_eq!(
        plain
            .with_credentials(&decrypt_only)
            .unwrap()
            .item(second)
            .await
            .unwrap()
            .unwrap()
            .description
            .as_deref(),
        Some(value)
    );
    let mut corrupted = stored[1].as_bytes().to_vec();
    corrupted[12] = if corrupted[12] == b'A' { b'B' } else { b'A' };
    sqlx::query("UPDATE items SET description=? WHERE id=?")
        .bind(String::from_utf8(corrupted).unwrap())
        .bind(first)
        .execute(&raw)
        .await
        .unwrap();
    assert!(matches!(
        encrypted.item(first).await,
        Err(oxdall::OxdallError::CredentialEnvelope)
    ));
}
