use sqlx::{Any, Transaction};

use crate::{OxdallError, Result};

use super::{Item, OxdallDb, User};

pub(crate) struct ItemWrite<'a> {
    pub title: &'a str,
    pub url: &'a str,
    pub kind: i64,
    pub colour: Option<&'a str>,
    pub icon: Option<&'a str>,
    pub appid: Option<&'a str>,
    pub appdescription: Option<&'a str>,
    pub config: Option<&'a str>,
    pub class: Option<&'a str>,
    pub pinned: bool,
    pub order: i64,
}

impl OxdallDb {
    pub(crate) async fn inventory(&self, owner: i64, deleted: bool) -> Result<Vec<Item>> {
        let compare = if deleted { "IS NOT NULL" } else { "IS NULL" };
        let sql = format!(
            "{} WHERE (user_id = 0 OR user_id = ?) AND deleted_at {compare} ORDER BY `order`, id",
            Item::SELECT
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(owner)
            .try_map(Item::decode)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(|item| self.decode_item(item))
            .collect()
    }

    pub(crate) async fn effective_key(&self, key: &str, user: i64) -> Result<Option<String>> {
        Ok(sqlx::query_scalar("SELECT CASE WHEN su.user_id IS NULL THEN s.value ELSE su.uservalue END FROM settings s LEFT JOIN setting_user su ON su.setting_id = s.id AND su.user_id = ? WHERE s.`key` = ?")
            .bind(user).bind(key).fetch_optional(&self.pool).await?.flatten())
    }

    pub(crate) async fn users(&self) -> Result<Vec<User>> {
        Ok(
            sqlx::query(sqlx::AssertSqlSafe(format!("{} ORDER BY id", User::SELECT)))
                .try_map(User::decode)
                .fetch_all(&self.pool)
                .await?,
        )
    }

    pub(crate) async fn user_by_autologin(&self, token: &str) -> Result<Option<User>> {
        Ok(sqlx::query(sqlx::AssertSqlSafe(format!(
            "{} WHERE autologin = ?",
            User::SELECT
        )))
        .bind(token)
        .try_map(User::decode)
        .fetch_optional(&self.pool)
        .await?
        .filter(|u| u.autologin.as_deref() == Some(token)))
    }

    pub(crate) async fn revoke_remember(&self, id: i64, nonce: &str) -> Result<()> {
        sqlx::query("UPDATE users SET remember_token = ? WHERE id = ?")
            .bind(nonce)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub(crate) async fn delete_user(&self, id: i64) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM item_tag WHERE item_id IN (SELECT id FROM items WHERE user_id = ?) OR tag_id IN (SELECT id FROM items WHERE user_id = ?)")
            .bind(id).bind(id).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM items WHERE user_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM setting_user WHERE user_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM users WHERE id = ? AND id <> 1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}

impl OxdallDb {
    pub(crate) async fn create(
        &self,
        tx: &mut Transaction<'_, Any>,
        owner: i64,
        item: &ItemWrite<'_>,
    ) -> Result<i64> {
        let config = item
            .config
            .map(|value| self.credentials.write(value))
            .transpose()?;
        sqlx::query("INSERT INTO items (title, url, type, user_id, colour, icon, appid, appdescription, description, class, pinned, `order`, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
        .bind(item.title).bind(item.url).bind(item.kind).bind(owner).bind(item.colour).bind(item.icon)
        .bind(item.appid).bind(item.appdescription).bind(config).bind(item.class)
        .bind(i64::from(item.pinned)).bind(item.order).execute(&mut **tx).await?.last_insert_id()
        .ok_or(OxdallError::IncompatibleDatabase("insert did not return an ID"))
    }

    pub(crate) async fn update(
        &self,
        tx: &mut Transaction<'_, Any>,
        id: i64,
        item: &ItemWrite<'_>,
    ) -> Result<()> {
        // Separate statement: unrelated edits do not read/normalize/rebind the opaque legacy bytes.
        sqlx::query("UPDATE items SET title = ?, url = ?, colour = ?, icon = ?, appid = ?, appdescription = ?, class = ?, pinned = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ? AND id <> 0 AND deleted_at IS NULL")
        .bind(item.title).bind(item.url).bind(item.colour).bind(item.icon).bind(item.appid).bind(item.appdescription)
        .bind(item.class).bind(i64::from(item.pinned)).bind(id).execute(&mut **tx).await?;
        if let Some(config) = item.config {
            let config = self.credentials.write(config)?;
            sqlx::query("UPDATE items SET description = ? WHERE id = ? AND id <> 0 AND deleted_at IS NULL")
                .bind(config)
                .bind(id)
                .execute(&mut **tx)
                .await?;
        }
        Ok(())
    }
}

pub(crate) async fn sync_tags(tx: &mut Transaction<'_, Any>, id: i64, tags: &[i64]) -> Result<()> {
    sqlx::query("DELETE FROM item_tag WHERE item_id = ?")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    for tag in tags {
        sqlx::query("INSERT INTO item_tag (item_id, tag_id, created_at, updated_at) VALUES (?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
            .bind(id).bind(tag).execute(&mut **tx).await?;
    }
    Ok(())
}
