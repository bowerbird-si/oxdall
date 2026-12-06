use std::collections::BTreeMap;

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Extension, Path, State},
    http::{HeaderMap, StatusCode, header},
    response::Html,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    apps::{
        engine,
        policy::ConnectorError,
        spec::{AppSpec, Config, FieldType},
    },
    data::Item,
};

use super::{Web, WebResult, auth::Access, internal};

pub(super) fn routes() -> Router<Web> {
    Router::new()
        .route("/appload", post(appload))
        .route("/single/{appid}", get(single))
        .route("/view/{name_view}", get(view))
        .route("/test_config", post(test_config))
        .route("/get_stats/{id}", get(stats))
}

#[derive(Deserialize)]
struct AppLoad {
    #[serde(alias = "appid")]
    app: Option<String>,
    item_id: Option<Id>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Id {
    Number(i64),
    String(String),
}

impl Id {
    fn value(self) -> WebResult<i64> {
        match self {
            Self::Number(id) => Ok(id),
            Self::String(id) => id.parse().map_err(|_| StatusCode::BAD_REQUEST),
        }
    }
}

pub(super) async fn catalog(state: &Web) -> WebResult<Vec<Value>> {
    let mut entries = BTreeMap::new();
    for app in state.apps.entries() {
        entries.insert(app.appid.clone(), metadata(state, &app.appid, json!(app)));
    }
    for app in state.db.applications().await.map_err(internal)? {
        if let std::collections::btree_map::Entry::Vacant(slot) = entries.entry(app.appid.clone()) {
            slot.insert(metadata(state, &app.appid, json!(app)));
        }
    }
    let mut apps = entries.into_values().collect::<Vec<_>>();
    apps.sort_by_cached_key(|app| app["name"].as_str().unwrap_or_default().to_lowercase());
    Ok(apps)
}

fn metadata(state: &Web, id: &str, mut app: Value) -> Value {
    app["colour"] = json!(if app["tile_background"] == "light" {
        "#fafbfc"
    } else {
        "#161b1f"
    });
    app["icon_url"] = json!(super::media_routes::catalog_icon_url(state, id));
    if let Some(spec) = state.specs.by_id(id) {
        app["custom"] = json!(format!("{}.config", spec.name));
    }
    app
}

async fn single(State(state): State<Web>, Path(id): Path<String>) -> WebResult<Json<Value>> {
    let app = state.apps.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(metadata(&state, &id, json!(app))))
}

async fn appload(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    headers: HeaderMap,
    body: Bytes,
) -> WebResult<Json<Value>> {
    let req: AppLoad = payload(&headers, &body)?;
    let Some(id) = req.app.filter(|id| !id.is_empty()) else {
        return Ok(Json(json!(catalog(&state).await?)));
    };
    let app = if let Some(app) = state.apps.get(&id) {
        json!(app)
    } else if let Some(app) = state.db.application(&id).await.map_err(internal)? {
        json!(app)
    } else {
        return Err(StatusCode::NOT_FOUND);
    };
    let mut app = metadata(&state, &id, app);
    if state.specs.by_id(&id).is_some()
        && let Some(item_id) = req.item_id
        && let Some(item) = state.db.item(item_id.value()?).await.map_err(internal)?
        && item.kind == 0
        && item.appid.as_deref() == Some(&id)
        && access.edits(&item)
    {
        app["appvalue"] = json!(item.description);
    }
    Ok(Json(app))
}

async fn view(State(state): State<Web>, Path(name): Path<String>) -> WebResult<Html<String>> {
    let spec = state.specs.by_view(&name).ok_or(StatusCode::NOT_FOUND)?;
    state
        .views
        .render_json("connector-config", &spec.form())
        .map(Html)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TestRequest {
    Nested { data: TestInput },
    Flat(TestInput),
}

#[derive(Deserialize)]
struct TestInput {
    #[serde(alias = "type", alias = "app")]
    appid: String,
    #[serde(default, alias = "id")]
    item_id: Option<Id>,
    url: String,
    #[serde(flatten)]
    config: Config,
}

fn saved(item: &Item) -> Config {
    item.description
        .as_deref()
        .and_then(|v| serde_json::from_str(v).ok())
        .unwrap_or_default()
}

async fn ignore_tls(state: &Web) -> bool {
    matches!(
        state
            .db
            .effective_key("skip_tls_verification", 0)
            .await
            .ok()
            .flatten()
            .as_deref(),
        Some("1" | "true")
    )
}

async fn test_config(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    headers: HeaderMap,
    body: Bytes,
) -> WebResult<Json<Value>> {
    let input = match payload(&headers, &body)? {
        TestRequest::Nested { data } | TestRequest::Flat(data) => data,
    };
    let spec = state.specs.by_id(&input.appid).ok_or(StatusCode::NOT_FOUND)?;
    let item = match input.item_id {
        Some(id) => {
            let item = state
                .db
                .item(id.value()?)
                .await
                .map_err(internal)?
                .ok_or(StatusCode::FORBIDDEN)?;
            if item.kind != 0 || !access.edits(&item) || item.appid.as_deref() != Some(&spec.appid) {
                return Err(StatusCode::FORBIDDEN);
            }
            Some(item)
        }
        None => None,
    };
    let mut config = validated_config(spec, &input.config)?;
    let base = spec.base(&config, &input.url).ok_or(StatusCode::BAD_REQUEST)?;
    if let Some(item) = item {
        let saved = saved(&item);
        let same_origin = spec
            .base(&saved, &item.url)
            .is_some_and(|url| url.origin() == base.origin());
        for field in &spec.fields {
            if config.contains_key(&field.key) {
                continue;
            }
            if let Some(secret) = saved
                .get(&field.key)
                .filter(|v| field.accepts(v) && v.as_str() != Some(""))
            {
                if !same_origin {
                    return Err(StatusCode::FORBIDDEN);
                }
                config.insert(field.key.clone(), secret.clone());
            }
        }
    }
    spec.defaults(&mut config);
    let _permit = state
        .outbound
        .try_acquire()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    match engine::run(
        spec,
        &config,
        base,
        access.profile == 1 || state.config.allow_internal_requests,
        ignore_tls(&state).await,
        true,
    )
    .await
    {
        Ok(_) => Ok(Json(json!({"status":"ok"}))),
        Err(ConnectorError::Destination) => Err(StatusCode::FORBIDDEN),
        Err(_) => Err(StatusCode::BAD_GATEWAY),
    }
}

pub(super) fn validated_config(spec: &AppSpec, proposed: &Config) -> WebResult<Config> {
    let mut changes = Config::new();
    for field in &spec.fields {
        let Some(value) = proposed.get(&field.key) else {
            continue;
        };
        if value.is_null() || (field.kind == FieldType::Secret && value.as_str() == Some("")) {
            continue;
        }
        if !field.accepts(value) {
            return Err(StatusCode::BAD_REQUEST);
        }
        changes.insert(field.key.clone(), value.clone());
    }
    Ok(changes)
}

async fn stats(
    State(state): State<Web>,
    Path(id): Path<i64>,
    Extension(access): Extension<Access>,
) -> Json<Value> {
    Json(
        stats_inner(state, id, access)
            .await
            .unwrap_or_else(|| json!({"status":"inactive","html":""})),
    )
}

async fn stats_inner(state: Web, id: i64, access: Access) -> Option<Value> {
    let item = state.db.item(id).await.ok()??;
    if item.kind != 0 || !access.sees(&item) {
        return None;
    }
    let spec = state.specs.by_id(item.appid.as_deref()?)?;
    let mut config: Config = serde_json::from_str(item.description.as_deref()?).ok()?;
    spec.defaults(&mut config);
    if !crate::apps::spec::truth(config.get("enabled")) {
        return None;
    }
    let base = spec.base(&config, &item.url)?;
    let _permit = state.outbound.try_acquire().ok()?;
    let tile = engine::run(
        spec,
        &config,
        base,
        access.profile == 1 || state.config.allow_internal_requests,
        ignore_tls(&state).await,
        false,
    )
    .await
    .ok()?;
    let html = if tile.pairs.is_empty() {
        String::new()
    } else {
        state
            .views
            .render_json("stat-tile", &json!({"pairs":tile.pairs,"title":item.title}))
            .ok()?
    };
    Some(json!({"status":tile.status,"html":html,"pairs":tile.pairs}))
}
// JavaScript's legacy form encoding nests the connector input in data[...].
fn payload<T: serde::de::DeserializeOwned>(headers: &HeaderMap, body: &[u8]) -> WebResult<T> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim)
        .unwrap_or("");
    match content_type {
        "application/json" => serde_json::from_slice(body).map_err(|_| StatusCode::BAD_REQUEST),
        "application/x-www-form-urlencoded" => {
            let mut fields = BTreeMap::new();
            let mut data = BTreeMap::new();
            for (key, value) in url::form_urlencoded::parse(body) {
                if key == "item_id" && value.is_empty() {
                    continue;
                }
                let previous =
                    if let Some(key) = key.strip_prefix("data[").and_then(|key| key.strip_suffix(']')) {
                        if matches!(key, "id" | "item_id") && value.is_empty() {
                            continue;
                        }
                        data.insert(key.to_owned(), json!(value))
                    } else {
                        fields.insert(key.into_owned(), json!(value))
                    };
                if previous.is_some() {
                    return Err(StatusCode::BAD_REQUEST);
                }
            }
            if !data.is_empty() && fields.insert("data".into(), json!(data)).is_some() {
                return Err(StatusCode::BAD_REQUEST);
            }
            serde_json::from_value(json!(fields)).map_err(|_| StatusCode::BAD_REQUEST)
        }
        _ => Err(StatusCode::UNSUPPORTED_MEDIA_TYPE),
    }
}
