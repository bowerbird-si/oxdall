use axum::{
    Json, Router,
    body::Bytes,
    extract::{Extension, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Any, Transaction};

use crate::{
    data::{ItemWrite, dashboard as store},
    media::fetch::http_url,
};

use super::{Web, WebResult, auth::Access, dashboard::slug, internal, views};

pub(super) fn routes() -> Router<Web> {
    Router::new()
        .route("/api/item", get(export).post(import))
        .route("/import", get(import_page))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Transfer {
    title: String,
    #[serde(default)]
    colour: Option<String>,
    url: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    appid: Option<String>,
    #[serde(default)]
    appdescription: Option<String>,
    #[serde(default)]
    pinned: Pinned,
    #[serde(default)]
    pinned_order: i64,
    #[serde(default)]
    tags: Vec<Tag>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Incoming {
    One(Transfer),
    Many(Vec<Transfer>),
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Tag {
    Title(String),
    Number(i64),
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Pinned {
    Integer(i64),
    Bool(bool),
    Text(String),
}

impl Default for Pinned {
    fn default() -> Self {
        Self::Integer(0)
    }
}

impl Pinned {
    fn checked(&self) -> Option<bool> {
        match self {
            Self::Integer(0) => Some(false),
            Self::Integer(1) => Some(true),
            Self::Bool(v) => Some(*v),
            Self::Text(v) if v == "0" || v == "1" => Some(v == "1"),
            _ => None,
        }
    }
}

async fn export(State(state): State<Web>, Extension(access): Extension<Access>) -> WebResult<Response> {
    let visible = state.db.visible_items(access.profile).await.map_err(internal)?;
    let mut output = Vec::new();
    for item in visible.iter().filter(|item| item.kind == 0 && access.edits(item)) {
        let tags = state.db.item_tags(item.id).await.map_err(internal)?;
        output.push(Transfer {
            title: item.title.clone(),
            colour: item.colour.clone(),
            url: item.url.clone(),
            description: item.description.clone(),
            appid: item.appid.clone(),
            appdescription: item.appdescription.clone(),
            pinned: Pinned::Integer(i64::from(item.pinned)),
            pinned_order: item.order,
            tags: tags
                .iter()
                .filter_map(|edge| {
                    visible.iter().find(|item| {
                        item.id == edge.tag_id && item.id != 0 && item.kind == 1 && access.sees(item)
                    })
                })
                .map(|tag| Tag::Title(tag.title.clone()))
                .collect(),
        });
    }
    Ok((
        [(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"HeimdallExport.json\"",
        )],
        Json(output),
    )
        .into_response())
}

async fn import_page(State(state): State<Web>, Extension(access): Extension<Access>) -> WebResult<Response> {
    views::render(&state, &access, "items.import", "Import items", &json!({})).await
}

async fn import(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    headers: HeaderMap,
    body: Bytes,
) -> WebResult<Json<Value>> {
    if !headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(';').next() == Some("application/json"))
    {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    if body.len() > 1024 * 1024 {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let items = match serde_json::from_slice::<Incoming>(&body).map_err(|_| StatusCode::BAD_REQUEST)? {
        Incoming::One(item) => vec![item],
        Incoming::Many(items) => items,
    };
    if items.len() > 500
        || items.iter().any(|i| {
            i.title.trim().is_empty()
                || i.title.chars().count() > 255
                || i.url.len() > 2048
                || http_url(&i.url).is_none()
                || i.pinned.checked().is_none()
                || i.tags.len() > 100
                || i.colour.as_ref().is_some_and(|v| v.len() > 255)
                || i.appid.as_ref().is_some_and(|v| v.len() > 255)
                || i.tags.iter().any(|t| match t {
                    Tag::Number(n) => *n != 0,
                    Tag::Title(v) => v.chars().count() > 255,
                })
        })
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let visible = state.db.visible_items(access.profile).await.map_err(internal)?;
    let mut resolved = std::collections::BTreeMap::<String, i64>::new();
    for tag in visible
        .iter()
        .rev()
        .filter(|t| t.kind == 1 && t.id != 0 && access.sees(t))
    {
        resolved.insert(tag.title.clone(), tag.id);
    }
    let mut tx = state
        .db
        .pool
        .begin()
        .await
        .map_err(crate::OxdallError::from)
        .map_err(internal)?;
    for item in items {
        create_item(&mut tx, &access, item, &mut resolved, &state.apps).await?;
    }
    tx.commit()
        .await
        .map_err(crate::OxdallError::from)
        .map_err(internal)?;
    Ok(Json(json!({"status":"OK"})))
}

async fn create_item(
    tx: &mut Transaction<'_, Any>,
    access: &Access,
    item: Transfer,
    resolved: &mut std::collections::BTreeMap<String, i64>,
    catalog: &crate::apps::catalog::Catalog,
) -> WebResult<()> {
    let mut parents = Vec::new();
    for tag in item.tags {
        let tag = match tag {
            Tag::Title(t) => t,
            Tag::Number(_) => "0".into(),
        };
        let tag = tag.trim();
        if tag.is_empty() {
            continue;
        }
        let id = if tag == "0" {
            0
        } else if let Some(id) = resolved.get(tag) {
            *id
        } else {
            let new = ItemWrite {
                title: tag,
                url: &slug(tag),
                kind: 1,
                colour: None,
                icon: None,
                appid: None,
                appdescription: None,
                config: None,
                class: None,
                pinned: false,
                order: 0,
            };
            let id = store::create(tx, access.profile, &new).await.map_err(internal)?;
            resolved.insert(tag.to_owned(), id);
            id
        };
        if !parents.contains(&id) {
            parents.push(id);
        }
    }
    if parents.is_empty() {
        parents.push(0);
    }
    let app = match item.appid.as_deref() {
        Some(id) if catalog.get(id).is_some() => catalog.get(id).map(|app| app.class.clone()),
        Some(id) => {
            // Use this transaction's connection (SQLite may have a one-slot pool).
            sqlx::query_scalar::<_, String>("SELECT name FROM applications WHERE appid = ?")
                .bind(id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(crate::OxdallError::from)
                .map_err(internal)?
        }
        None => None,
    };
    let write = ItemWrite {
        title: &item.title,
        url: &item.url,
        kind: 0,
        colour: item.colour.as_deref(),
        icon: None,
        appid: item.appid.as_deref(),
        appdescription: item.appdescription.as_deref(),
        config: item.description.as_deref(),
        class: app.as_deref(),
        pinned: item.pinned.checked().unwrap_or(false),
        order: item.pinned_order,
    };
    let id = store::create(tx, access.profile, &write)
        .await
        .map_err(internal)?;
    store::sync_tags(tx, id, &parents).await.map_err(internal)
}

pub(crate) fn validate_import_bytes(bytes: &[u8]) -> bool {
    const MAX_IMPORT_BYTES: usize = 2 * 1024 * 1024;
    if bytes.is_empty() || bytes.len() > MAX_IMPORT_BYTES {
        return false;
    }
    let parsed: Incoming = match serde_json::from_slice(bytes) {
        Ok(value) => value,
        Err(_) => return false,
    };
    let items = match parsed {
        Incoming::One(item) => vec![item],
        Incoming::Many(items) => items,
    };
    !items.is_empty()
        && items.len() <= 2_000
        && items.iter().all(|item| {
            !item.title.trim().is_empty() && http_url(&item.url).is_some() && item.pinned.checked().is_some()
        })
}
