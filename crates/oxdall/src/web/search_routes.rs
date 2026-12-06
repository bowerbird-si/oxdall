use axum::{
    Json, Router,
    extract::{Extension, Query, State},
    http::StatusCode,
    response::Redirect,
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    data::Item,
    media::fetch::SafeUrlFetcher,
    search::{self, Foundation},
};

use super::{
    Web, WebResult,
    auth::Access,
    dashboard::{item_icon_url, target},
    internal,
};

pub(super) fn routes() -> Router<Web> {
    Router::new()
        .route("/search", get(redirect))
        .route("/search/items", get(items))
        .route("/search/autocomplete", get(autocomplete))
}

#[derive(Deserialize)]
struct Input {
    provider: Option<String>,
    q: Option<String>,
}

async fn redirect(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    Query(input): Query<Input>,
) -> WebResult<Redirect> {
    let q = input.q.as_deref().unwrap_or("");
    if q.len() > 4096 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let provider = input.provider.as_deref().ok_or(StatusCode::NOT_FOUND)?;
    if provider == "tiles" {
        let q: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
        return Ok(Redirect::to(&format!("{}?q={q}", state.path("/"))));
    }
    let dest = if let Ok(id) = provider.parse::<i64>() {
        let item = state
            .db
            .item(id)
            .await
            .map_err(internal)?
            .filter(|i| i.kind == 0 && access.sees(i))
            .ok_or(StatusCode::NOT_FOUND)?;
        foundation(&state, &item)
            .await?
            .and_then(|f| f.destination(&item.url, q))
    } else {
        search::load(&state.www())
            .get(provider)
            .and_then(|p| p.destination(q))
    }
    .ok_or(StatusCode::NOT_FOUND)?;
    Ok(Redirect::to(dest.as_str()))
}

pub(super) async fn foundation(state: &Web, item: &Item) -> WebResult<Option<Foundation>> {
    if let Some(kind) = Foundation::for_item(item, None) {
        return Ok(Some(kind));
    }
    let Some(appid) = item.appid.as_deref() else {
        return Ok(None);
    };
    if let Some(app) = state.apps.get(appid) {
        return Ok(Foundation::for_item(item, Some(&app.name)));
    }
    let app = state.db.application(appid).await.map_err(internal)?;
    Ok(Foundation::for_item(
        item,
        app.as_ref().map(|app| app.name.as_str()),
    ))
}

pub(super) async fn options(
    state: &Web,
    access: &Access,
    items: &[Item],
    chosen: &str,
) -> WebResult<Vec<Value>> {
    let mut options = search::load(&state.www())
        .into_iter()
        .map(|(id, provider)| json!({"selected":id==chosen,"id":id,"name":provider.name}))
        .collect::<Vec<_>>();
    for item in items.iter().filter(|i| i.kind == 0 && access.sees(i)) {
        if foundation(state, item).await?.is_some() {
            let id = item.id.to_string();
            options.push(json!({"selected":id==chosen,"id":id,"name":item.title}));
        }
    }
    Ok(options)
}

async fn items(State(state): State<Web>, Extension(access): Extension<Access>) -> WebResult<Json<Value>> {
    let available = state.db.visible_items(access.profile).await.map_err(internal)?;
    let tags: std::collections::BTreeMap<_, _> = available
        .iter()
        .filter(|i| i.kind == 1 && i.id != 0 && access.sees(i))
        .map(|i| (i.id, i.title.as_str()))
        .collect();
    let mut result = Vec::new();
    for item in available.iter().filter(|i| i.kind == 0 && access.sees(i)) {
        let parents = state.db.item_tags(item.id).await.map_err(internal)?;
        let names = parents
            .iter()
            .filter_map(|edge| tags.get(&edge.tag_id))
            .collect::<Vec<_>>();
        let link = crate::media::fetch::http_url(&item.url)
            .map(|url| url.to_string())
            .unwrap_or_default();
        result.push(json!({"id":item.id,"title":item.title,"url":link,"colour":item.colour,"icon":item_icon_url(&state, item),"tags":names}));
    }
    let enabled = state
        .db
        .effective_key("homepage_search", access.profile)
        .await
        .map_err(internal)?;
    let mut fallback = Value::Null;
    if access.writable
        && matches!(enabled.as_deref(), Some("true" | "1"))
        && let Some(provider) = state
            .db
            .effective_key("search_provider", access.profile)
            .await
            .map_err(internal)?
        && !matches!(provider.as_str(), "" | "tiles" | "none")
    {
        let providers = options(&state, &access, &available, &provider).await?;
        if let Some(p) = providers.iter().find(|p| p["selected"] == true) {
            fallback = json!({"provider":provider,"name":p["name"],"url":state.path("/search")});
        }
    }
    Ok(Json(
        json!({"items":result,"fallback":fallback,"target":target(&state, access.profile).await?}),
    ))
}

async fn autocomplete(State(state): State<Web>, Query(input): Query<Input>) -> Json<Vec<String>> {
    let empty = Json(vec![]);
    let provider = input.provider.as_deref().unwrap_or("");
    let q = input.q.as_deref().unwrap_or("");
    if q.trim().is_empty() || q.len() > 512 {
        return empty;
    }
    let Some(url) = search::load(&state.www())
        .get(provider)
        .and_then(|p| p.suggestions_url(q))
    else {
        return empty;
    };
    let Ok(_permit) = state.outbound.try_acquire() else {
        return empty;
    };
    match (SafeUrlFetcher {
        allow_internal: false,
    })
    .fetch(&url, search::MAX_AUTOCOMPLETE_BODY)
    .await
    {
        Ok(bytes) => Json(search::parse_suggestions(provider, &bytes)),
        Err(_) => empty,
    }
}
