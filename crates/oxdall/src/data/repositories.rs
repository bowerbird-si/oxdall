use sqlx::{Row, any::AnyRow};

use super::{Backend, OxdallDb};
use crate::Result;

// Composed SELECT text contains only compile-time identifiers, projections and
// clauses. Every runtime value is passed separately via SQLx bind parameters.

/// The visible or deleted state of a Heimdall tile or tag (PHP Item).
#[non_exhaustive]
pub struct Item {
    /// Tile or tag ID. Root is zero.
    pub id: i64,
    /// Display title.
    pub title: String,
    /// Tile color.
    pub colour: Option<String>,
    /// Icon reference.
    pub icon: Option<String>,
    /// Navigation URL.
    pub url: String,
    /// Opaque enhanced app configuration. May contain secrets and need not be valid JSON.
    /// Non-UTF-8 values are not exposed as text. They remain untouched in storage.
    pub description: Option<String>,
    /// Whether the tile is pinned.
    pub pinned: bool,
    /// Display order.
    pub order: i64,
    /// Soft-deletion timestamp.
    pub deleted_at: Option<String>,
    /// Creation timestamp.
    pub created_at: Option<String>,
    /// Last edit timestamp.
    pub updated_at: Option<String>,
    /// Zero for an app and one for a tag.
    pub kind: i64,
    /// Owner ID. Zero means shared.
    pub user_id: i64,
    /// Legacy connector class, never executed by Oxdall.
    pub class: Option<String>,
    /// Catalog application ID.
    pub appid: Option<String>,
    /// Human-readable tile description.
    pub appdescription: Option<String>,
    /// Legacy role restriction.
    pub role: Option<String>,
}
impl Item {
    pub(super) const SELECT: &str = "SELECT `id` + 0, `title`, `colour`, `icon`, `url`, CAST(CASE WHEN `description` IS NOT NULL THEN HEX(`description`) END AS CHAR), `pinned` + 0, `order` + 0, CAST(`deleted_at` AS CHAR), CAST(`created_at` AS CHAR), CAST(`updated_at` AS CHAR), `type` + 0, `user_id` + 0, `class`, `appid`, `appdescription`, `role` FROM items";
    pub(super) fn decode(row: AnyRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get(0)?,
            title: row.try_get(1)?,
            colour: row.try_get(2)?,
            icon: row.try_get(3)?,
            url: row.try_get(4)?,
            description: row
                .try_get::<Option<String>, _>(5)?
                .and_then(|hex| decode_hex_text(hex.as_bytes())),
            pinned: row.try_get::<i64, _>(6)? != 0,
            order: row.try_get(7)?,
            deleted_at: row.try_get(8)?,
            created_at: row.try_get(9)?,
            updated_at: row.try_get(10)?,
            kind: row.try_get(11)?,
            user_id: row.try_get(12)?,
            class: row.try_get(13)?,
            appid: row.try_get(14)?,
            appdescription: row.try_get(15)?,
            role: row.try_get(16)?,
        })
    }
}

// SQLite volumes can contain invalid UTF-8 even in TEXT columns. Decode a
// lossless SQL projection and decline to expose malformed text to consumers.
fn decode_hex_text(hex: &[u8]) -> Option<String> {
    let (chunks, remainder) = hex.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let bytes = chunks
        .iter()
        .map(|pair| {
            let digit = |byte: u8| char::from(byte).to_digit(16).map(|d| d as u8);
            Some((digit(pair[0])? << 4) | digit(pair[1])?)
        })
        .collect::<Option<Vec<_>>>()?;
    String::from_utf8(bytes).ok()
}

/// A row of the Item parents/children pivot, including duplicate edges.
#[non_exhaustive]
pub struct ItemTag {
    /// Child item.
    pub item_id: i64,
    /// Parent tag.
    pub tag_id: i64,
    /// Creation timestamp.
    pub created_at: Option<String>,
    /// Last edit timestamp.
    pub updated_at: Option<String>,
}
impl ItemTag {
    pub(super) const SELECT: &str = "SELECT `item_id` + 0, `tag_id` + 0, CAST(`created_at` AS CHAR), CAST(`updated_at` AS CHAR) FROM item_tag";
    pub(super) fn decode(row: AnyRow) -> sqlx::Result<Self> {
        Ok(Self {
            item_id: row.try_get(0)?,
            tag_id: row.try_get(1)?,
            created_at: row.try_get(2)?,
            updated_at: row.try_get(3)?,
        })
    }
}

/// A Heimdall user profile (PHP User).
#[non_exhaustive]
pub struct User {
    /// User ID.
    pub id: i64,
    /// Unique login name.
    pub username: String,
    /// Profile email. It is not a unique identifier.
    pub email: String,
    /// Avatar path.
    pub avatar: Option<String>,
    /// Legacy bcrypt hash, or null for a passwordless profile.
    pub password: Option<String>,
    /// Legacy autologin token.
    pub autologin: Option<String>,
    /// Whether read-only access is enabled.
    pub public_front: bool,
    /// Legacy remember-me token.
    pub remember_token: Option<String>,
    /// Creation timestamp.
    pub created_at: Option<String>,
    /// Last edit timestamp.
    pub updated_at: Option<String>,
}
impl User {
    pub(super) const SELECT: &str = "SELECT `id` + 0, `username`, `email`, `avatar`, `password`, `autologin`, `public_front` + 0, `remember_token`, CAST(`created_at` AS CHAR), CAST(`updated_at` AS CHAR) FROM users";
    pub(super) fn decode(row: AnyRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get(0)?,
            username: row.try_get(1)?,
            email: row.try_get(2)?,
            avatar: row.try_get(3)?,
            password: row.try_get(4)?,
            autologin: row.try_get(5)?,
            public_front: row.try_get::<i64, _>(6)? != 0,
            remember_token: row.try_get(7)?,
            created_at: row.try_get(8)?,
            updated_at: row.try_get(9)?,
        })
    }
}

/// A legacy Laravel password-reset row, stored without a primary key.
#[non_exhaustive]
pub struct ResetToken {
    /// Email used for the request.
    pub email: String,
    /// Opaque token hash.
    pub token: String,
    /// Request timestamp.
    pub created_at: Option<String>,
}
impl ResetToken {
    pub(super) const SELECT: &str =
        "SELECT `email`, `token`, CAST(`created_at` AS CHAR) FROM password_reset_tokens";
    pub(super) fn decode(row: AnyRow) -> sqlx::Result<Self> {
        Ok(Self {
            email: row.try_get(0)?,
            token: row.try_get(1)?,
            created_at: row.try_get(2)?,
        })
    }
}

/// A base Heimdall setting (PHP Setting).
#[non_exhaustive]
pub struct Setting {
    /// Setting ID.
    pub id: i64,
    /// Setting group ID.
    pub group_id: i64,
    /// Setting name.
    pub key: String,
    /// Editor input type.
    pub kind: String,
    /// Opaque JSON options, if configured.
    pub options: Option<String>,
    /// Translation key.
    pub label: String,
    /// Base setting value.
    pub value: Option<String>,
    /// Display order, stored as a string.
    pub order: String,
    /// Whether this setting is system-owned.
    pub system: bool,
}
impl Setting {
    pub(super) const SELECT: &str = "SELECT `id` + 0, `group_id` + 0, `key`, `type`, `options`, `label`, `value`, `order`, `system` + 0 FROM settings";
    pub(super) fn decode(row: AnyRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get(0)?,
            group_id: row.try_get(1)?,
            key: row.try_get(2)?,
            kind: row.try_get(3)?,
            options: row.try_get(4)?,
            label: row.try_get(5)?,
            value: row.try_get(6)?,
            order: row.try_get(7)?,
            system: row.try_get::<i64, _>(8)? != 0,
        })
    }
}

/// A Heimdall settings display group (PHP SettingGroup).
#[non_exhaustive]
pub struct SettingGroup {
    /// Group ID.
    pub id: i64,
    /// Translation key.
    pub title: String,
    /// Display order.
    pub order: i64,
}
impl SettingGroup {
    pub(super) const SELECT: &str = "SELECT `id` + 0, `title`, `order` + 0 FROM setting_groups";
    pub(super) fn decode(row: AnyRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get(0)?,
            title: row.try_get(1)?,
            order: row.try_get(2)?,
        })
    }
}

/// An application from the Heimdall catalog or a private installation (PHP Application).
#[non_exhaustive]
#[derive(serde::Serialize)]
pub struct Application {
    /// Catalog identity.
    pub appid: String,
    /// Display name.
    pub name: String,
    /// Catalog revision, when known.
    pub sha: Option<String>,
    /// Icon reference.
    pub icon: Option<String>,
    /// Public website.
    pub website: Option<String>,
    /// Application license metadata, not a license grant from Oxdall.
    pub license: Option<String>,
    /// Display description.
    pub description: Option<String>,
    /// Whether Heimdall recognizes an enhanced connector.
    pub enhanced: bool,
    /// Light or dark tile background.
    pub tile_background: String,
    /// Creation timestamp.
    pub created_at: Option<String>,
    /// Last edit timestamp.
    pub updated_at: Option<String>,
    /// Legacy class name.
    pub class: Option<String>,
}
impl Application {
    pub(super) const SELECT: &str = "SELECT `appid`, `name`, `sha`, `icon`, `website`, `license`, `description`, `enhanced` + 0, `tile_background`, CAST(`created_at` AS CHAR), CAST(`updated_at` AS CHAR), `class` FROM applications";
    pub(super) fn decode(row: AnyRow) -> sqlx::Result<Self> {
        Ok(Self {
            appid: row.try_get(0)?,
            name: row.try_get(1)?,
            sha: row.try_get(2)?,
            icon: row.try_get(3)?,
            website: row.try_get(4)?,
            license: row.try_get(5)?,
            description: row.try_get(6)?,
            enhanced: row.try_get::<i64, _>(7)? != 0,
            tile_background: row.try_get(8)?,
            created_at: row.try_get(9)?,
            updated_at: row.try_get(10)?,
            class: row.try_get(11)?,
        })
    }
}

/// Safe inventory entry from Laravel’s jobs table. Payloads are never loaded.
#[non_exhaustive]
#[derive(serde::Serialize)]
pub struct PendingJob {
    /// Queue record ID.
    pub id: i64,
    /// Queue name.
    pub queue: String,
    /// Number of execution attempts.
    pub attempts: i64,
    /// Reservation time in Unix seconds.
    pub reserved_at: Option<i64>,
    /// Availability time in Unix seconds.
    pub available_at: i64,
    /// Enqueue time in Unix seconds.
    pub created_at: i64,
}
impl PendingJob {
    pub(super) const SELECT: &str = "SELECT `id` + 0, `queue`, `attempts` + 0, `reserved_at` + 0, `available_at` + 0, `created_at` + 0 FROM jobs";
    pub(super) fn decode(row: AnyRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get(0)?,
            queue: row.try_get(1)?,
            attempts: row.try_get(2)?,
            reserved_at: row.try_get(3)?,
            available_at: row.try_get(4)?,
            created_at: row.try_get(5)?,
        })
    }
}

/// Safe inventory entry from Laravel’s failed_jobs table. Payloads and errors are not loaded.
#[non_exhaustive]
#[derive(serde::Serialize)]
pub struct FailedJob {
    /// Failure record ID.
    pub id: i64,
    /// Queue connection name.
    pub connection: String,
    /// Queue name.
    pub queue: String,
    /// Failure timestamp.
    pub failed_at: String,
}
impl FailedJob {
    pub(super) const SELECT: &str =
        "SELECT `id` + 0, `connection`, `queue`, CAST(`failed_at` AS CHAR) FROM failed_jobs";
    pub(super) fn decode(row: AnyRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get(0)?,
            connection: row.try_get(1)?,
            queue: row.try_get(2)?,
            failed_at: row.try_get(3)?,
        })
    }
}

/// A Laravel cache row, with the value kept opaque.
#[non_exhaustive]
pub struct CacheEntry {
    /// Cache key.
    pub key: String,
    /// Opaque value, not deserialized.
    pub value: String,
    /// Expiration in Unix seconds.
    pub expiration: i64,
}
impl CacheEntry {
    pub(super) const SELECT: &str = "SELECT `key`, `value`, `expiration` + 0 FROM cache";
    pub(super) fn decode(row: AnyRow) -> sqlx::Result<Self> {
        Ok(Self {
            key: row.try_get(0)?,
            value: row.try_get(1)?,
            expiration: row.try_get(2)?,
        })
    }
}

/// A Laravel cache lock leased to its owner.
#[non_exhaustive]
pub struct CacheLock {
    /// Lock key.
    pub key: String,
    /// Opaque lock owner.
    pub owner: String,
    /// Expiration in Unix seconds.
    pub expiration: i64,
}
impl CacheLock {
    pub(super) const SELECT: &str = "SELECT `key`, `owner`, `expiration` + 0 FROM cache_locks";
    pub(super) fn decode(row: AnyRow) -> sqlx::Result<Self> {
        Ok(Self {
            key: row.try_get(0)?,
            owner: row.try_get(1)?,
            expiration: row.try_get(2)?,
        })
    }
}

/// An entry in the existing Laravel migration ledger.
#[non_exhaustive]
#[derive(serde::Serialize)]
pub struct Migration {
    /// Ledger record ID.
    pub id: i64,
    /// Migration name.
    pub migration: String,
    /// Applied batch number.
    pub batch: i64,
}
impl Migration {
    pub(super) const SELECT: &str = "SELECT `id` + 0, `migration`, `batch` + 0 FROM migrations";
    pub(super) fn decode(row: AnyRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get(0)?,
            migration: row.try_get(1)?,
            batch: row.try_get(2)?,
        })
    }
}

/// Presence and value of a per-user `setting_user` override.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum SettingOverride {
    /// No row exists. Read the base setting instead.
    Inherit,
    /// A row exists. An empty string is distinct from SQL NULL.
    Set(Option<String>),
}

impl OxdallDb {
    /// Reads an item, excluding soft-deleted items, as PHP's scoped `Item::find` does.
    /// Ownership/visibility must be checked separately at the HTTP boundary.
    pub async fn item(&self, id: i64) -> Result<Option<Item>> {
        let sql = format!("{} WHERE id = ? AND deleted_at IS NULL", Item::SELECT);
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .try_map(Item::decode)
            .fetch_optional(&self.pool)
            .await?
            .map(|item| self.decode_item(item))
            .transpose()
    }

    /// Lists the live tiles and tags visible to a user, including shared items.
    pub async fn visible_items(&self, user_id: i64) -> Result<Vec<Item>> {
        let sql = format!(
            "{} WHERE deleted_at IS NULL AND (user_id = 0 OR user_id = ?) ORDER BY `order`, id",
            Item::SELECT
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(user_id)
            .try_map(Item::decode)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(|item| self.decode_item(item))
            .collect()
    }

    /// Inserts a basic app tile, returning its assigned ID (PHP `Item::create`).
    pub async fn insert_tile(
        &self,
        title: &str,
        url: &str,
        user_id: i64,
        appid: Option<&str>,
        config: Option<&str>,
    ) -> Result<i64> {
        let config = config.map(|value| self.credentials.write(value)).transpose()?;
        let result = sqlx::query("INSERT INTO items (title, url, user_id, appid, description, created_at, updated_at) VALUES (?, ?, ?, ?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
            .bind(title).bind(url).bind(user_id).bind(appid).bind(config).execute(&self.pool).await?;
        result
            .last_insert_id()
            .ok_or(crate::OxdallError::IncompatibleDatabase(
                "insert did not return an ID",
            ))
    }

    /// Updates the title and timestamp only. Never parses or rewrites connector config.
    pub async fn rename_item(&self, id: i64, title: &str) -> Result<bool> {
        Ok(sqlx::query("UPDATE items SET title = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ? AND id <> 0 AND deleted_at IS NULL")
            .bind(title).bind(id).execute(&self.pool).await?.rows_affected() != 0)
    }

    /// Soft-deletes an item (PHP `Item::delete`), leaving root and tags unchanged.
    pub async fn soft_delete_item(&self, id: i64) -> Result<()> {
        sqlx::query("UPDATE items SET deleted_at = CURRENT_TIMESTAMP, updated_at = CURRENT_TIMESTAMP WHERE id = ? AND id <> 0 AND deleted_at IS NULL")
            .bind(id).execute(&self.pool).await?;
        Ok(())
    }

    /// Returns every existing item/tag edge for a child, including duplicates.
    pub async fn item_tags(&self, id: i64) -> Result<Vec<ItemTag>> {
        let sql = format!(
            "{} WHERE item_id = ? ORDER BY tag_id, created_at, updated_at",
            ItemTag::SELECT
        );
        Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .try_map(ItemTag::decode)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Adds one edge without deduplication (PHP `parents()->attach()`).
    pub async fn attach_tag(&self, item_id: i64, tag_id: i64) -> Result<()> {
        sqlx::query("INSERT INTO item_tag (item_id, tag_id, created_at, updated_at) VALUES (?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
            .bind(item_id).bind(tag_id).execute(&self.pool).await?;
        Ok(())
    }

    /// Loads a profile by ID (PHP `User::find`).
    pub async fn user(&self, id: i64) -> Result<Option<User>> {
        let sql = format!("{} WHERE id = ?", User::SELECT);
        Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .try_map(User::decode)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Looks up a profile by its unique username, not email.
    pub async fn user_by_name(&self, username: &str) -> Result<Option<User>> {
        let sql = format!("{} WHERE username = ?", User::SELECT);
        Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(username)
            .try_map(User::decode)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Inserts a profile with a pre-hashed password, or a passwordless profile.
    pub async fn insert_user(&self, username: &str, email: &str, password_hash: Option<&str>) -> Result<i64> {
        let result = sqlx::query("INSERT INTO users (username, email, password, created_at, updated_at) VALUES (?, ?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
            .bind(username).bind(email).bind(password_hash).execute(&self.pool).await?;
        result
            .last_insert_id()
            .ok_or(crate::OxdallError::IncompatibleDatabase(
                "insert did not return an ID",
            ))
    }

    /// Updates a profile's public dashboard switch.
    pub async fn set_public_front(&self, id: i64, enabled: bool) -> Result<()> {
        sqlx::query("UPDATE users SET public_front = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?")
            .bind(i64::from(enabled))
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Lists password-reset token records for an email without collapsing duplicates.
    pub async fn reset_tokens(&self, email: &str) -> Result<Vec<ResetToken>> {
        let sql = format!("{} WHERE email = ? ORDER BY created_at", ResetToken::SELECT);
        Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(email)
            .try_map(ResetToken::decode)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Adds a password-reset token hash without assuming email is a database key.
    pub async fn insert_reset_token(&self, email: &str, token_hash: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO password_reset_tokens (email, token, created_at) VALUES (?, ?, CURRENT_TIMESTAMP)",
        )
        .bind(email)
        .bind(token_hash)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Lists base settings (PHP `Setting::all`).
    pub async fn settings(&self) -> Result<Vec<Setting>> {
        let sql = format!("{} ORDER BY id", Setting::SELECT);
        Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
            .try_map(Setting::decode)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Lists display groups (PHP `SettingGroup::all`).
    pub async fn setting_groups(&self) -> Result<Vec<SettingGroup>> {
        let sql = format!("{} ORDER BY `order`, id", SettingGroup::SELECT);
        Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
            .try_map(SettingGroup::decode)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Updates a settings group's display order.
    pub async fn reorder_setting_group(&self, id: i64, order: i64) -> Result<()> {
        sqlx::query("UPDATE setting_groups SET `order` = ? WHERE id = ?")
            .bind(order)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Writes a base setting, leaving reserved system settings alone.
    pub async fn set_base_setting(&self, id: i64, value: Option<&str>) -> Result<()> {
        sqlx::query("UPDATE settings SET value = ? WHERE id = ? AND `system` = 0")
            .bind(value)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Reads a pivot row, distinguishing absence, null and empty.
    pub async fn setting_override(&self, setting: i64, user: i64) -> Result<SettingOverride> {
        let value =
            sqlx::query_scalar("SELECT uservalue FROM setting_user WHERE setting_id = ? AND user_id = ?")
                .bind(setting)
                .bind(user)
                .fetch_optional(&self.pool)
                .await?;
        Ok(value.map_or(SettingOverride::Inherit, SettingOverride::Set))
    }

    /// Reads the effective setting value. Only a missing pivot row falls back.
    pub async fn effective_setting(&self, setting: i64, user: i64) -> Result<Option<String>> {
        Ok(sqlx::query_scalar("SELECT CASE WHEN su.user_id IS NULL THEN s.value ELSE su.uservalue END FROM settings s LEFT JOIN setting_user su ON su.setting_id = s.id AND su.user_id = ? WHERE s.id = ?")
            .bind(user).bind(setting).fetch_optional(&self.pool).await?.flatten())
    }

    /// Inserts or updates a per-user setting override without rewriting the base value.
    pub async fn set_setting_override(&self, setting: i64, user: i64, value: Option<&str>) -> Result<()> {
        let sql = match self.backend {
            Backend::Sqlite => {
                "INSERT INTO setting_user (setting_id, user_id, uservalue) VALUES (?, ?, ?) ON CONFLICT(setting_id, user_id) DO UPDATE SET uservalue = ?"
            }
            #[cfg(feature = "mysql")]
            Backend::Mysql => {
                "INSERT INTO setting_user (setting_id, user_id, uservalue) VALUES (?, ?, ?) ON DUPLICATE KEY UPDATE uservalue = ?"
            }
        };
        sqlx::query(sql)
            .bind(setting)
            .bind(user)
            .bind(value)
            .bind(value)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Removes an override so the base value is inherited again.
    pub async fn remove_setting_override(&self, setting: i64, user: i64) -> Result<()> {
        sqlx::query("DELETE FROM setting_user WHERE setting_id = ? AND user_id = ?")
            .bind(setting)
            .bind(user)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Loads an app by its unique catalog ID, including private/local apps.
    pub async fn application(&self, appid: &str) -> Result<Option<Application>> {
        let sql = format!("{} WHERE appid = ?", Application::SELECT);
        Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(appid)
            .try_map(Application::decode)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub(crate) async fn applications(&self) -> Result<Vec<Application>> {
        Ok(sqlx::query(Application::SELECT)
            .try_map(Application::decode)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Adds one catalog row without replacing names, revisions, or private rows.
    pub async fn insert_application(&self, appid: &str, name: &str, enhanced: bool) -> Result<()> {
        sqlx::query("INSERT INTO applications (appid, name, enhanced, created_at, updated_at) VALUES (?, ?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
            .bind(appid).bind(name).bind(i64::from(enhanced)).execute(&self.pool).await?;
        Ok(())
    }

    /// Lists pending Laravel jobs for cutover without reading or executing their payloads.
    pub async fn inspect_pending_jobs(&self) -> Result<Vec<PendingJob>> {
        let sql = format!("{} ORDER BY id", PendingJob::SELECT);
        Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
            .try_map(PendingJob::decode)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Lists failed Laravel jobs without reading their serialized payloads or exceptions.
    pub async fn inspect_failed_jobs(&self) -> Result<Vec<FailedJob>> {
        let sql = format!("{} ORDER BY id", FailedJob::SELECT);
        Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
            .try_map(FailedJob::decode)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Reads an opaque cache entry (Laravel's database cache store).
    pub async fn cache_entry(&self, key: &str) -> Result<Option<CacheEntry>> {
        let sql = format!("{} WHERE `key` = ?", CacheEntry::SELECT);
        Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(key)
            .try_map(CacheEntry::decode)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Reads a stored Laravel cache lease without acquiring or extending it.
    pub async fn cache_lock(&self, key: &str) -> Result<Option<CacheLock>> {
        let sql = format!("{} WHERE `key` = ?", CacheLock::SELECT);
        Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(key)
            .try_map(CacheLock::decode)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Removes an expired cache value only if it is still expired at the supplied time.
    pub async fn remove_expired_cache_entry(&self, key: &str, now: i64) -> Result<()> {
        sqlx::query("DELETE FROM cache WHERE `key` = ? AND expiration <= ?")
            .bind(key)
            .bind(now)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Removes an expired cache lease without affecting renewed leases.
    pub async fn remove_expired_cache_lock(&self, key: &str, now: i64) -> Result<()> {
        sqlx::query("DELETE FROM cache_locks WHERE `key` = ? AND expiration <= ?")
            .bind(key)
            .bind(now)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Reads the Laravel migration ledger without changing its IDs or batch numbers.
    pub async fn migration_ledger(&self) -> Result<Vec<Migration>> {
        let sql = format!("{} ORDER BY id", Migration::SELECT);
        Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
            .try_map(Migration::decode)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Counts live app tiles (excluding tags) and profiles for `GET /health`.
    pub async fn health_counts(&self) -> Result<(i64, i64)> {
        let (items, users) = tokio::try_join!(
            sqlx::query_scalar("SELECT COUNT(*) FROM items WHERE type = 0 AND deleted_at IS NULL")
                .fetch_one(&self.pool),
            sqlx::query_scalar("SELECT COUNT(*) FROM users").fetch_one(&self.pool),
        )?;
        Ok((items, users))
    }
}
