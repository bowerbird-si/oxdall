use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Extension, FromRequest, Multipart, Path, Query, Request, State},
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    OxdallError,
    data::{Item, ItemWrite, dashboard as store},
    media::{Bucket, MAX_IMAGE, fetch::http_url},
};

use super::{
    Web, WebResult,
    auth::{Access, MAX_BODY},
    internal, media_routes, search_routes, views,
};

const ERR: fn(sqlx::Error) -> StatusCode = |e| internal(OxdallError::from(e));

pub(super) fn routes() -> Router<Web> {
    Router::new()
        .route("/", get(home))
        .route("/home", get(home))
        .route("/tag/{slug}", get(tag))
        .route("/items", get(list).post(create))
        .route("/items/create", get(new))
        .route("/items/trash", get(trash))
        .route("/items/{id}/edit", get(edit))
        .route(
            "/items/{id}",
            post(update).put(update).patch(update).delete(remove),
        )
        .route("/items/{id}/delete", post(remove))
        .route("/items/restore/{id}", post(restore))
        .route("/items/pintoggle/{id}", post(pin_short))
        .route("/items/pintoggle/{id}/{ajax}", post(pin_ajax))
        .route("/items/pintoggle/{id}/{ajax}/{tag}", post(pin_tag))
        .route("/tags", get(list).post(create))
        .route("/tags/create", get(new))
        .route("/tags/trash", get(trash))
        .route("/tags/{id}/edit", get(edit))
        .route(
            "/tags/{id}",
            post(update).put(update).patch(update).delete(remove),
        )
        .route("/tags/{id}/delete", post(remove))
        .route("/tags/restore/{id}", post(restore))
        .route("/tag/restore/{id}", post(restore))
        .route("/tag/add/{tag}/{item}", post(add_tag))
        .route("/order", post(order))
        .route("/titlecolour", get(title_colour))
        .route("/settings", get(settings))
        .route(
            "/settings/edit/{id}",
            get(setting).post(save_setting).patch(save_setting),
        )
        .route("/settings/clear/{id}", post(clear_setting))
        .route("/users", get(users).post(create_user))
        .route("/users/create", get(new_user))
        .route("/users/{id}/edit", get(edit_user))
        .route(
            "/users/{id}",
            post(update_user)
                .put(update_user)
                .patch(update_user)
                .delete(delete_user),
        )
        .route("/users/{id}/delete", post(delete_user))
}

#[derive(Default)]
struct Fields {
    values: BTreeMap<String, Vec<String>>,
    file: Option<Vec<u8>>,
}
impl Fields {
    fn push(&mut self, key: String, value: String) {
        self.values.entry(key).or_default().push(value);
    }
    fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key)?.last().map(String::as_str)
    }
    fn all(&self, key: &str) -> impl Iterator<Item = &str> {
        let with_brackets = format!("{key}[]");
        self.values
            .get(key)
            .into_iter()
            .chain(self.values.get(&with_brackets))
            .flatten()
            .map(String::as_str)
    }
    fn checked(&self, key: &str, fallback: bool) -> bool {
        self.get(key).map_or(fallback, truth)
    }
}

async fn fields(state: &Web, request: Request) -> WebResult<Fields> {
    let kind = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .unwrap_or("");
    let mut fields = Fields::default();
    match kind {
        "multipart/form-data" => {
            let mut multipart = Multipart::from_request(request, state)
                .await
                .map_err(|_| StatusCode::BAD_REQUEST)?;
            while let Some(field) = multipart.next_field().await.map_err(|e| e.status())? {
                let key = field.name().ok_or(StatusCode::BAD_REQUEST)?.to_owned();
                if field.file_name().is_some() {
                    if !matches!(key.as_str(), "file" | "avatar" | "value") || fields.file.is_some() {
                        return Err(StatusCode::BAD_REQUEST);
                    }
                    let file = field.bytes().await.map_err(|e| e.status())?;
                    if file.len() > MAX_IMAGE {
                        return Err(StatusCode::PAYLOAD_TOO_LARGE);
                    }
                    if !file.is_empty() {
                        fields.file = Some(file.to_vec());
                    }
                } else {
                    fields.push(key, field.text().await.map_err(|e| e.status())?);
                }
            }
        }
        "application/json" | "application/x-www-form-urlencoded" => {
            let is_json = kind == "application/json";
            let bytes = to_bytes(request.into_body(), MAX_BODY)
                .await
                .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
            if is_json {
                let values: BTreeMap<String, Value> =
                    serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
                for (key, value) in values {
                    if key == "config" && value.is_object() {
                        fields.push(key, value.to_string());
                    } else {
                        let values = match value {
                            Value::Array(values) => values,
                            v => vec![v],
                        };
                        for value in values {
                            let s = match value {
                                Value::String(s) => s,
                                Value::Bool(v) => v.to_string(),
                                Value::Number(v) => v.to_string(),
                                Value::Null => continue,
                                _ => return Err(StatusCode::BAD_REQUEST),
                            };
                            fields.push(key.clone(), s);
                        }
                    }
                }
            } else {
                for (k, v) in url::form_urlencoded::parse(&bytes) {
                    fields.push(k.into_owned(), v.into_owned());
                }
            }
        }
        _ => return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE),
    }
    Ok(fields)
}

pub(super) fn icon_url(state: &Web, raw: Option<&str>, bucket: &str) -> String {
    let Some(raw) = raw.filter(|v| !v.is_empty()) else {
        return String::new();
    };
    let raw = raw
        .strip_prefix("/storage/")
        .or_else(|| raw.strip_prefix("storage/"))
        .unwrap_or(raw);
    let path = if raw.contains('/') {
        raw.to_owned()
    } else {
        format!("{bucket}/{raw}")
    };
    let Some((kind, rest)) = path.split_once('/') else {
        return String::new();
    };
    let Some(bucket) = Bucket::parse(kind) else {
        return String::new();
    };
    if rest
        .split('/')
        .any(|p| p.is_empty() || matches!(p, "." | "..") || p.contains(['\\', '\0']))
    {
        return String::new();
    }
    let rest = rest
        .split('/')
        .map(|s| {
            url::form_urlencoded::byte_serialize(s.as_bytes())
                .collect::<String>()
                .replace('+', "%20")
        })
        .collect::<Vec<_>>()
        .join("/");
    state.path(&format!("/storage/{}/{rest}", bucket.name()))
}

fn truth(v: &str) -> bool {
    matches!(v, "1" | "true" | "on")
}

pub(super) fn slug(title: &str) -> String {
    let normalized = deunicode::deunicode(title).to_ascii_lowercase();
    normalized
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn colour(raw: Option<&str>) -> &str {
    raw.filter(|s| {
        matches!(s.len(), 4 | 7 | 9) && s.starts_with('#') && s[1..].bytes().all(|c| c.is_ascii_hexdigit())
    })
    .unwrap_or("#303943")
}

fn contrast(value: &str) -> &'static str {
    let value = colour(Some(value));
    let hex = &value[1..];
    let channels = if hex.len() == 3 {
        [0, 1, 2].map(|i| u8::from_str_radix(&hex[i..i + 1], 16).unwrap_or_default() * 17)
    } else {
        [0, 2, 4].map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or_default())
    };
    let [r, g, b] = channels.map(u32::from);
    if 299 * r + 587 * g + 114 * b > 150_000 {
        " darker"
    } else {
        ""
    }
}

async fn title_colour(Query(q): Query<BTreeMap<String, String>>) -> String {
    q.get("color").map_or("", |v| contrast(v)).to_owned()
}

pub(super) async fn target(state: &Web, owner: i64) -> WebResult<String> {
    Ok(match state
        .db
        .effective_key("window_target", owner)
        .await
        .map_err(internal)?
        .as_deref()
    {
        Some("heimdall") => "heimdall",
        Some("_blank") => "_blank",
        _ => "_self",
    }
    .into())
}

#[derive(Serialize)]
struct Tile<'a> {
    id: i64,
    title: &'a str,
    link: String,
    edit: String,
    icon: String,
    colour: &'a str,
    contrast: &'static str,
    description: &'a str,
    is_tag: bool,
    live: bool,
    pin: String,
    pinned: bool,
    deletable: bool,
    delete: String,
    restore: String,
}

pub(super) fn item_icon_url(state: &Web, item: &Item) -> String {
    if item.kind == 0 {
        state.path(&format!("/item-icons/{}", item.id))
    } else {
        icon_url(state, item.icon.as_deref(), "icons")
    }
}

fn tile<'a>(state: &Web, access: &Access, item: &'a Item) -> Tile<'a> {
    let kind = if item.kind == 0 { "items" } else { "tags" };
    let id = item.id;
    let edit = access.edits(item);
    Tile {
        id,
        title: if id == 0 { "Dashboard" } else { &item.title },
        link: if item.kind == 1 {
            state.path(&format!(
                "/tag/{}",
                url::form_urlencoded::byte_serialize(item.url.as_bytes())
                    .collect::<String>()
                    .replace('+', "%20")
            ))
        } else {
            http_url(&item.url).map(|v| v.to_string()).unwrap_or_default()
        },
        edit: if edit && id != 0 {
            state.path(&format!("/{kind}/{id}/edit"))
        } else {
            String::new()
        },
        icon: item_icon_url(state, item),
        colour: colour(item.colour.as_deref()),
        contrast: contrast(item.colour.as_deref().unwrap_or_default()),
        description: item.appdescription.as_deref().unwrap_or_default(),
        is_tag: item.kind == 1,
        live: item.kind == 0
            && item
                .appid
                .as_deref()
                .is_some_and(|id| state.specs.by_id(id).is_some()),
        pin: if edit && id != 0 {
            state.path(&format!("/items/pintoggle/{id}"))
        } else {
            String::new()
        },
        pinned: item.pinned,
        deletable: edit && id != 0,
        delete: state.path(&format!("/{kind}/{id}/delete")),
        restore: state.path(&format!("/{kind}/restore/{id}")),
    }
}

#[derive(Serialize)]
struct Category<'a> {
    title: &'a str,
    id: i64,
    apps: Vec<Tile<'a>>,
}

async fn home(State(state): State<Web>, Extension(access): Extension<Access>) -> WebResult<Response> {
    page(&state, &access, None).await
}

async fn tag(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    Path(slug): Path<String>,
) -> WebResult<Response> {
    page(&state, &access, Some(&slug)).await
}

async fn page(state: &Web, access: &Access, tag: Option<&str>) -> WebResult<Response> {
    let inventory = state.db.visible_items(access.profile).await.map_err(internal)?;
    let shown = inventory.iter().filter(|i| access.sees(i)).collect::<Vec<_>>();
    let current = tag
        .map(|slug| {
            shown
                .iter()
                .find(|i| i.kind == 1 && i.id != 0 && i.url == slug)
                .copied()
                .ok_or(StatusCode::NOT_FOUND)
        })
        .transpose()?;
    let mode = state
        .db
        .effective_key("treat_tags_as", access.profile)
        .await
        .map_err(internal)?;
    let mode = mode.as_deref().unwrap_or("folders");
    let tags = shown
        .iter()
        .copied()
        .filter(|i| i.kind == 1 && i.id != 0 && i.pinned)
        .collect::<Vec<_>>();
    let mut edges = BTreeMap::new();
    for item in shown.iter().filter(|i| i.kind == 0) {
        edges.insert(
            item.id,
            state
                .db
                .item_tags(item.id)
                .await
                .map_err(internal)?
                .into_iter()
                .map(|edge| edge.tag_id)
                .collect::<Vec<_>>(),
        );
    }
    let children = |id| {
        shown
            .iter()
            .copied()
            .filter(|i| {
                i.kind == 0
                    && i.pinned
                    && edges
                        .get(&i.id)
                        .is_some_and(|v| v.contains(&id) || (id == 0 && v.is_empty()))
            })
            .map(|i| tile(state, access, i))
            .collect::<Vec<_>>()
    };
    let mut categories = Vec::new();
    let mut apps = Vec::new();
    if let Some(current) = current {
        apps = children(current.id);
    } else if mode == "categories" {
        for tag in inventory
            .iter()
            .filter(|i| i.kind == 1 && (i.id == 0 || i.pinned))
        {
            let apps = children(tag.id);
            if !apps.is_empty() {
                categories.push(Category {
                    title: if tag.id == 0 { "Dashboard" } else { &tag.title },
                    id: tag.id,
                    apps,
                });
            }
        }
    } else if mode == "tags" {
        apps.extend(
            shown
                .iter()
                .filter(|i| i.kind == 0 && i.pinned)
                .map(|i| tile(state, access, i)),
        );
    } else {
        apps.extend(tags.iter().map(|i| tile(state, access, i)));
        apps.extend(children(0));
    }
    let search = state
        .db
        .effective_key("search_provider", access.profile)
        .await
        .map_err(internal)?
        .unwrap_or_default();
    let search_on = state
        .db
        .effective_key("homepage_search", access.profile)
        .await
        .map_err(internal)?
        .as_deref()
        .is_some_and(truth);
    let providers = search_routes::options(state, access, &inventory, &search).await?;
    let data = json!({
        "apps":apps,"categories":categories,"grouped":mode=="categories" && current.is_none(),
        "tags":if mode=="tags" {tags.iter().map(|i| tile(state,access,i)).collect::<Vec<_>>()} else {vec![]},
        "target":target(state,access.profile).await?,
        "search_enabled":search_on && access.writable,"providers":providers,
        "empty":apps.is_empty() && categories.is_empty(),
        "all_apps":shown.iter().filter(|i| i.id!=0 && access.edits(i)).map(|i| tile(state,access,i)).collect::<Vec<_>>()
    });
    views::render(
        state,
        access,
        "welcome",
        current.map_or("Dashboard", |t| t.title.as_str()),
        &data,
    )
    .await
}

fn kind(uri: &Uri) -> i64 {
    i64::from(uri.path().starts_with("/tags") || uri.path().starts_with("/tag/"))
}
fn group(kind: i64) -> &'static str {
    if kind == 1 { "tags" } else { "items" }
}

async fn list(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    uri: Uri,
) -> WebResult<Response> {
    inventory(&state, &access, kind(&uri), false).await
}
async fn trash(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    uri: Uri,
) -> WebResult<Response> {
    inventory(&state, &access, kind(&uri), true).await
}
async fn inventory(state: &Web, access: &Access, kind: i64, trash: bool) -> WebResult<Response> {
    let items = state
        .db
        .inventory(access.profile, trash)
        .await
        .map_err(internal)?;
    let entries = items
        .iter()
        .filter(|i| i.kind == kind && i.id != 0 && access.sees(i))
        .map(|i| tile(state, access, i))
        .collect::<Vec<_>>();
    let name = group(kind);
    let key = format!("{name}.{}", if trash { "trash" } else { "list" });
    let meta = json!({"entries":entries,"is_items":kind==0,"trash":trash,"new":state.path(&format!("/{name}/create")),
        "trash_path":state.path(&format!("/{name}/trash")),"list_path":state.path(&format!("/{name}"))});
    views::render(
        state,
        access,
        &key,
        if trash {
            "Trash"
        } else if kind == 1 {
            "Tags"
        } else {
            "Items"
        },
        &meta,
    )
    .await
}

async fn editable(state: &Web, access: &Access, id: i64, kind: i64) -> WebResult<Item> {
    state
        .db
        .item(id)
        .await
        .map_err(internal)?
        .filter(|i| i.kind == kind && id != 0 && access.edits(i))
        .ok_or(StatusCode::NOT_FOUND)
}

async fn new(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    uri: Uri,
) -> WebResult<Response> {
    form(&state, &access, kind(&uri), None).await
}
async fn edit(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    uri: Uri,
    Path(id): Path<i64>,
) -> WebResult<Response> {
    let kind = kind(&uri);
    let item = editable(&state, &access, id, kind).await?;
    form(&state, &access, kind, Some(&item)).await
}

async fn form(state: &Web, access: &Access, kind: i64, item: Option<&Item>) -> WebResult<Response> {
    let group = group(kind);
    let view = format!("{group}.{}", if item.is_some() { "edit" } else { "create" });
    let tag_ids = if let Some(item) = item {
        state
            .db
            .item_tags(item.id)
            .await
            .map_err(internal)?
            .into_iter()
            .map(|edge| edge.tag_id)
            .collect()
    } else {
        vec![0]
    };
    let tags = state.db.visible_items(access.profile).await.map_err(internal)?.into_iter().filter(|t| t.kind == 1 && access.sees(t))
        .map(|tag| json!({"id":tag.id,"name":if tag.id==0 {"Dashboard"} else {&tag.title},"selected":tag_ids.contains(&tag.id)})).collect::<Vec<_>>();
    let selected = item.and_then(|i| i.appid.as_deref()).unwrap_or_default();
    let applications = if kind == 0 {
        super::apps_routes::catalog(state)
            .await?
            .into_iter()
            .map(|app| json!({"selected":app["appid"] == selected,"id":app["appid"],"name":app["name"]}))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let unported = state.specs.by_id(selected).is_none()
        && if let Some(app) = state.apps.get(selected) {
            app.enhanced
        } else if selected.is_empty() {
            false
        } else {
            state
                .db
                .application(selected)
                .await
                .map_err(internal)?
                .is_some_and(|app| app.enhanced)
        };
    let title = match (kind, item.is_some()) {
        (0, false) => "Add item",
        (0, true) => "Edit item",
        (1, false) => "Add tag",
        _ => "Edit tag",
    };
    views::render(state,access,&view,title,&json!({
        "action":if let Some(item) = item {state.path(&format!("/{group}/{}",item.id))} else {state.path(&format!("/{group}"))},
        "item_id":item.map(|i| i.id),"unported":unported,"editing":item.is_some(),"title_value":item.map(|v|v.title.as_str()),"url":item.map(|v|v.url.as_str()),
        "colour":item.and_then(|v|v.colour.as_deref()),"icon":item.and_then(|v|v.icon.as_deref()),
        "icon_url":item.map(|i|item_icon_url(state,i)),"appdescription":item.and_then(|v|v.appdescription.as_deref()),
        "pinned":item.is_none_or(|v|v.pinned),"tags":tags,"applications":applications,
        "preview":item.map(|i| tile(state,access,i))
    })).await
}

async fn create(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    request: Request,
) -> WebResult<Redirect> {
    write_item(&state, &access, None, request).await
}
async fn update(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
    request: Request,
) -> WebResult<Redirect> {
    write_item(&state, &access, Some(id), request).await
}
async fn write_item(state: &Web, access: &Access, id: Option<i64>, request: Request) -> WebResult<Redirect> {
    let kind = kind(request.uri());
    let existing = match id {
        Some(id) => Some(editable(state, access, id, kind).await?),
        None => None,
    };
    let mut input = fields(state, request).await?;
    let old = existing.as_ref();
    let title = input
        .get("title")
        .or_else(|| old.map(|t| t.title.as_str()))
        .map(str::trim)
        .unwrap_or("");
    if title.is_empty() || title.chars().count() > 255 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let url = if kind == 1 {
        slug(title)
    } else {
        let value = input
            .get("url")
            .or_else(|| old.map(|t| t.url.as_str()))
            .unwrap_or("");
        if value.len() > 2048 || http_url(value).is_none() {
            return Err(StatusCode::BAD_REQUEST);
        }
        value.to_owned()
    };
    if url.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let title = title.to_owned();
    let supplied_icon = input
        .get("icon")
        .filter(|v| old.is_none_or(|o| o.icon.as_deref() != Some(*v)))
        .map(str::to_owned);
    let icon = if let Some(file) = input.file.take() {
        Some(media_routes::save(state, Bucket::Icons, file).await?)
    } else if let Some(raw) = supplied_icon {
        if http_url(&raw).is_some() {
            Some(media_routes::remote_icon(state, &raw).await?)
        } else if raw.is_empty() {
            None
        } else if icon_url(state, Some(&raw), "icons").is_empty() {
            return Err(StatusCode::BAD_REQUEST);
        } else {
            Some(raw)
        }
    } else {
        old.and_then(|o| o.icon.clone())
    };
    let appid = input
        .get("appid")
        .or_else(|| old.and_then(|i| i.appid.as_deref()))
        .filter(|s| !matches!(*s, "" | "null"));
    let class = if old.is_some_and(|i| i.appid.as_deref() == appid) {
        old.and_then(|i| i.class.clone())
    } else if let Some(app) = appid.and_then(|id| state.apps.get(id)) {
        Some(app.class.clone())
    } else if let Some(id) = appid {
        state
            .db
            .application(id)
            .await
            .map_err(internal)?
            .map(|app| app.class.unwrap_or(app.name))
    } else {
        None
    };
    let config = if let Some(spec) = appid.and_then(|id| state.specs.by_id(id)) {
        config_input(&input, old, spec, &url)?
    } else {
        // Unported enhanced settings are opaque, including on launcher edits.
        None
    };
    let write = ItemWrite {
        title: &title,
        url: &url,
        kind,
        colour: input
            .get("colour")
            .or_else(|| old.and_then(|i| i.colour.as_deref())),
        icon: icon.as_deref(),
        appid,
        appdescription: input
            .get("appdescription")
            .or_else(|| old.and_then(|i| i.appdescription.as_deref())),
        config: config.as_deref(),
        class: class.as_deref(),
        pinned: input.checked("pinned", old.is_none_or(|i| i.pinned)),
        order: old.map_or(0, |i| i.order),
    };
    let tags = if kind != 0 || (id.is_some() && input.all("tags").next().is_none()) {
        None
    } else {
        Some(validate_tags(state, access, input.all("tags")).await?)
    };
    let mut tx = state.db.pool.begin().await.map_err(ERR)?;
    let id = if let Some(id) = id {
        state.db.update(&mut tx, id, &write).await.map_err(internal)?;
        id
    } else {
        state
            .db
            .create(&mut tx, access.profile, &write)
            .await
            .map_err(internal)?
    };
    if let Some(tags) = tags {
        store::sync_tags(&mut tx, id, &tags).await.map_err(internal)?;
    }
    tx.commit().await.map_err(ERR)?;
    Ok(Redirect::to(&state.path(&format!("/{}", group(kind)))))
}

fn config_input(
    input: &Fields,
    old: Option<&Item>,
    spec: &crate::apps::spec::AppSpec,
    url: &str,
) -> WebResult<Option<String>> {
    use crate::apps::spec::{Config, FieldType};
    let mut changes = if let Some(config) = input.get("config") {
        serde_json::from_str::<Config>(config).map_err(|_| StatusCode::BAD_REQUEST)?
    } else {
        Config::new()
    };
    for field in &spec.fields {
        let key = format!("config[{}]", field.key);
        if field.kind == FieldType::MultiSelect {
            let values = input.all(&key).filter(|v| !v.is_empty()).collect::<Vec<_>>();
            if input.all(&key).next().is_some() {
                changes.insert(field.key.clone(), json!(values));
            }
        } else if let Some(value) = input.get(&key) {
            changes.insert(field.key.clone(), json!(value));
        }
    }
    let changes = super::apps_routes::validated_config(spec, &changes)?;
    let same = old.filter(|i| i.appid.as_deref() == Some(&spec.appid));
    let mut prior = same
        .and_then(|i| i.description.as_deref())
        .and_then(|v| serde_json::from_str::<Config>(v).ok())
        .unwrap_or_default();
    let old_base = same.and_then(|i| spec.base(&prior, &i.url));
    let reuses_secret = spec.fields.iter().any(|field| {
        field.kind == FieldType::Secret
            && !changes.contains_key(&field.key)
            && prior
                .get(&field.key)
                .and_then(Value::as_str)
                .is_some_and(|v| !v.is_empty())
    });
    let changed = !changes.is_empty();
    prior.extend(changes);
    if reuses_secret && spec.base(&prior, url).map(|base| base.origin()) != old_base.map(|base| base.origin())
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok((changed || (old.is_some() && same.is_none())).then(|| Value::Object(prior).to_string()))
}

async fn validate_tags<'a>(
    state: &Web,
    access: &Access,
    tags: impl Iterator<Item = &'a str>,
) -> WebResult<Vec<i64>> {
    let mut ids = BTreeSet::new();
    for raw in tags.filter(|v| !v.is_empty()).take(101) {
        let id = raw.parse::<i64>().map_err(|_| StatusCode::BAD_REQUEST)?;
        if id != 0
            && !state
                .db
                .item(id)
                .await
                .map_err(internal)?
                .is_some_and(|i| i.kind == 1 && access.sees(&i))
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        ids.insert(id);
    }
    if ids.len() > 100 {
        return Err(StatusCode::BAD_REQUEST);
    }
    if ids.is_empty() {
        ids.insert(0);
    }
    Ok(ids.into_iter().collect())
}

async fn remove(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    uri: Uri,
    Path(id): Path<i64>,
) -> WebResult<Redirect> {
    let kind = kind(&uri);
    editable(&state, &access, id, kind).await?;
    state.db.soft_delete_item(id).await.map_err(internal)?;
    Ok(Redirect::to(&state.path(&format!("/{}", group(kind)))))
}

async fn restore(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    uri: Uri,
    Path(id): Path<i64>,
) -> WebResult<Redirect> {
    let kind = kind(&uri);
    if id == 0
        || !state
            .db
            .inventory(access.profile, true)
            .await
            .map_err(internal)?
            .iter()
            .any(|i| i.id == id && i.kind == kind && access.edits(i))
    {
        return Err(StatusCode::NOT_FOUND);
    }
    sqlx::query("UPDATE items SET deleted_at = NULL, updated_at = CURRENT_TIMESTAMP WHERE id = ?")
        .bind(id)
        .execute(&state.db.pool)
        .await
        .map_err(ERR)?;
    Ok(Redirect::to(&state.path(&format!("/{}/trash", group(kind)))))
}

async fn pin_short(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
) -> WebResult<Response> {
    pin(&state, &access, id, false, 0).await
}
async fn pin_ajax(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    Path((id, ajax)): Path<(i64, String)>,
) -> WebResult<Response> {
    pin(&state, &access, id, truth(&ajax), 0).await
}
async fn pin_tag(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    Path((id, ajax, tag)): Path<(i64, String, i64)>,
) -> WebResult<Response> {
    pin(&state, &access, id, truth(&ajax), tag).await
}
async fn pin(state: &Web, access: &Access, id: i64, ajax: bool, tag: i64) -> WebResult<Response> {
    if id == 0
        || !state
            .db
            .item(id)
            .await
            .map_err(internal)?
            .is_some_and(|i| access.edits(&i))
    {
        return Err(StatusCode::NOT_FOUND);
    }
    let current = if tag == 0 {
        None
    } else {
        Some(
            state
                .db
                .item(tag)
                .await
                .map_err(internal)?
                .filter(|i| i.kind == 1 && access.sees(i))
                .ok_or(StatusCode::NOT_FOUND)?
                .url,
        )
    };
    sqlx::query("UPDATE items SET pinned = CASE WHEN pinned = 0 THEN 1 ELSE 0 END WHERE id = ? AND deleted_at IS NULL")
        .bind(id).execute(&state.db.pool).await.map_err(ERR)?;
    if !ajax {
        return Ok(Redirect::to(&state.path("/")).into_response());
    }
    page(state, access, current.as_deref()).await
}

async fn add_tag(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    Path((tag, item)): Path<(i64, i64)>,
) -> WebResult<Json<i32>> {
    editable(&state, &access, item, 0).await?;
    if tag != 0
        && !state
            .db
            .item(tag)
            .await
            .map_err(internal)?
            .is_some_and(|i| i.kind == 1 && access.sees(&i))
    {
        return Err(StatusCode::NOT_FOUND);
    }
    if !state
        .db
        .item_tags(item)
        .await
        .map_err(internal)?
        .iter()
        .any(|e| e.tag_id == tag)
    {
        state.db.attach_tag(item, tag).await.map_err(internal)?;
    }
    Ok(Json(1))
}

async fn order(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    request: Request,
) -> WebResult<StatusCode> {
    let fields = fields(&state, request).await?;
    let ids = fields
        .all("order")
        .filter(|v| !v.is_empty())
        .map(str::parse::<i64>)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    if ids.len() > 1000 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let inventory = state.db.visible_items(access.profile).await.map_err(internal)?;
    let edits = inventory
        .into_iter()
        .filter(|i| access.edits(i))
        .map(|i| i.id)
        .collect::<BTreeSet<_>>();
    let mut tx = state.db.pool.begin().await.map_err(ERR)?;
    for (index, id) in ids.into_iter().enumerate() {
        if edits.contains(&id) {
            sqlx::query("UPDATE items SET `order` = ? WHERE id = ? AND deleted_at IS NULL")
                .bind(index as i64)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(ERR)?;
        }
    }
    tx.commit().await.map_err(ERR)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn settings(State(state): State<Web>, Extension(access): Extension<Access>) -> WebResult<Response> {
    let mut grouped: BTreeMap<i64, Vec<Value>> = BTreeMap::new();
    let mut settings = state.db.settings().await.map_err(internal)?;
    settings.sort_by_key(|s| (s.order.parse::<i64>().unwrap_or_default(), s.id));
    for setting in settings {
        let value = state
            .db
            .effective_setting(setting.id, access.profile)
            .await
            .map_err(internal)?;
        let edit = if setting.system {
            String::new()
        } else {
            state.path(&format!("/settings/edit/{}", setting.id))
        };
        grouped.entry(setting.group_id).or_default().push(json!({
            "key":setting.key,"label":setting.label,"value":value,"edit":edit
        }));
    }
    let groups = state
        .db
        .setting_groups()
        .await
        .map_err(internal)?
        .into_iter()
        .map(|g| json!({"title":g.title,"entries":grouped.remove(&g.id).unwrap_or_default()}))
        .collect::<Vec<_>>();
    views::render(
        &state,
        &access,
        "settings.list",
        "Settings",
        &json!({"groups":groups}),
    )
    .await
}

async fn setting(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
) -> WebResult<Response> {
    let s = state
        .db
        .settings()
        .await
        .map_err(internal)?
        .into_iter()
        .find(|s| s.id == id && !s.system)
        .ok_or(StatusCode::NOT_FOUND)?;
    let value = state
        .db
        .effective_setting(id, access.profile)
        .await
        .map_err(internal)?
        .unwrap_or_default();
    let opts = s
        .options
        .as_deref()
        .and_then(|o| serde_json::from_str::<BTreeMap<String, String>>(o).ok())
        .unwrap_or_default();
    let options = if s.key == "search_provider" {
        let items = state.db.visible_items(access.profile).await.map_err(internal)?;
        search_routes::options(&state, &access, &items, &value).await?
    } else {
        opts.into_iter()
            .map(|(id, name)| json!({"selected":id==value,"id":id,"name":name}))
            .collect::<Vec<_>>()
    };
    views::render(&state,&access,"settings.edit",&s.key,&json!({
        "action":state.path(&format!("/settings/edit/{id}")),"clear":state.path(&format!("/settings/clear/{id}")),
        "value":value,"checked":truth(&value),"textarea":s.kind=="textarea","checkbox":s.kind=="boolean",
        "image":s.kind=="image","options":options,"select":!options.is_empty()
    })).await
}

async fn save_setting(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
    request: Request,
) -> WebResult<Redirect> {
    save_setting_inner(&state, &access, id, Some(request)).await
}
async fn clear_setting(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
) -> WebResult<Redirect> {
    save_setting_inner(&state, &access, id, None).await
}
async fn save_setting_inner(
    state: &Web,
    access: &Access,
    id: i64,
    request: Option<Request>,
) -> WebResult<Redirect> {
    let s = state
        .db
        .settings()
        .await
        .map_err(internal)?
        .into_iter()
        .find(|s| s.id == id && !s.system)
        .ok_or(StatusCode::NOT_FOUND)?;
    if s.key == "custom_js" && !access.protected && !state.config.allow_custom_js {
        return Err(StatusCode::FORBIDDEN);
    }
    let mut input = if let Some(req) = request {
        fields(state, req).await?
    } else {
        Fields::default()
    };
    let raw = input
        .get("value")
        .or_else(|| input.get("uservalue"))
        .unwrap_or("")
        .to_owned();
    let value = if s.key == "background_image" {
        if let Some(file) = input.file.take() {
            media_routes::save(state, Bucket::Backgrounds, file).await?
        } else {
            raw
        }
    } else if s.kind == "boolean" && !raw.is_empty() {
        if truth(&raw) { "1".into() } else { "0".into() }
    } else {
        raw
    };
    if value.len() > 65535
        || (s.key == "trianglify_seed" && value.len() > 1024)
        || (s.key == "treat_tags_as" && !matches!(value.as_str(), "" | "folders" | "tags" | "categories"))
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    state
        .db
        .set_setting_override(id, access.profile, Some(&value))
        .await
        .map_err(internal)?;
    Ok(Redirect::to(&state.path("/settings")))
}

async fn users(State(state): State<Web>, Extension(access): Extension<Access>) -> WebResult<Response> {
    let profiles = state
        .db
        .users()
        .await
        .map_err(internal)?
        .into_iter()
        .map(|u| {
            json!({
                "name":u.username,"email":u.email,"edit":state.path(&format!("/users/{}/edit",u.id)),
                "delete":if u.id==1 {String::new()} else {state.path(&format!("/users/{}/delete",u.id))}
            })
        })
        .collect::<Vec<_>>();
    views::render(
        &state,
        &access,
        "users.index",
        "Users",
        &json!({"profiles":profiles}),
    )
    .await
}
async fn new_user(State(state): State<Web>, Extension(access): Extension<Access>) -> WebResult<Response> {
    views::render(
        &state,
        &access,
        "users.create",
        "Add user",
        &json!({"action":state.path("/users")}),
    )
    .await
}
async fn edit_user(
    State(state): State<Web>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
) -> WebResult<Response> {
    let user = state
        .db
        .user(id)
        .await
        .map_err(internal)?
        .ok_or(StatusCode::NOT_FOUND)?;
    views::render(
        &state,
        &access,
        "users.edit",
        "Edit user",
        &json!({
            "action":state.path(&format!("/users/{id}")),"username":user.username,"email":user.email,
            "public_front":user.public_front,"editing":true,"autologin":user.autologin,
            "avatar":icon_url(&state,user.avatar.as_deref(),"avatars")
        }),
    )
    .await
}
async fn create_user(State(state): State<Web>, request: Request) -> WebResult<Redirect> {
    write_user(&state, None, request).await
}
async fn update_user(State(state): State<Web>, Path(id): Path<i64>, request: Request) -> WebResult<Redirect> {
    write_user(&state, Some(id), request).await
}
async fn write_user(state: &Web, id: Option<i64>, request: Request) -> WebResult<Redirect> {
    let old = match id {
        Some(id) => Some(
            state
                .db
                .user(id)
                .await
                .map_err(internal)?
                .ok_or(StatusCode::NOT_FOUND)?,
        ),
        None => None,
    };
    let mut input = fields(state, request).await?;
    let avatar = if let Some(file) = input.file.take() {
        Some(media_routes::save(state, Bucket::Avatars, file).await?)
    } else {
        old.as_ref().and_then(|u| u.avatar.clone())
    };
    let name = input
        .get("username")
        .or_else(|| old.as_ref().map(|u| u.username.as_str()))
        .map(str::trim)
        .unwrap_or("");
    let email = input
        .get("email")
        .or_else(|| old.as_ref().map(|u| u.email.as_str()))
        .unwrap_or("");
    if name.is_empty() || name.len() > 255 || name.contains(':') || email.len() > 255 || !email.contains('@')
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let supplied = input.get("password").filter(|v| !v.is_empty());
    let password = if let Some(password) = supplied {
        if password.len() > 72 || input.get("password_confirmation").is_some_and(|v| v != password) {
            return Err(StatusCode::BAD_REQUEST);
        }
        let permit = state
            .passwords
            .clone()
            .try_acquire_owned()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let value = password.to_owned();
        Some(
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                bcrypt::hash(value, 12)
            })
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            .map_err(|_| StatusCode::BAD_REQUEST)?,
        )
    } else if input.checked("clear_password", false) {
        None
    } else {
        old.as_ref().and_then(|u| u.password.clone())
    };
    let public = i64::from(input.checked("public_front", old.as_ref().is_some_and(|u| u.public_front)));
    let autologin = match input.get("autologin") {
        Some("generate") => Some(uuid::Uuid::new_v4().to_string()),
        Some("") => None,
        Some(v) if uuid::Uuid::parse_str(v).is_ok_and(|id| !id.is_nil()) && v.len() == 36 => {
            Some(v.to_owned())
        }
        Some(_) => return Err(StatusCode::BAD_REQUEST),
        None => old.as_ref().and_then(|u| u.autologin.clone()),
    };
    let result = if let Some(id) = id {
        sqlx::query("UPDATE users SET username=?,email=?,password=?,public_front=?,avatar=?,autologin=?,updated_at=CURRENT_TIMESTAMP WHERE id=?")
            .bind(name).bind(email).bind(password).bind(public).bind(avatar).bind(autologin).bind(id).execute(&state.db.pool).await
    } else {
        sqlx::query("INSERT INTO users (username,email,password,public_front,avatar,autologin,created_at,updated_at) VALUES (?,?,?,?,?,?,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)")
            .bind(name).bind(email).bind(password).bind(public).bind(avatar).bind(autologin).execute(&state.db.pool).await
    };
    result.map_err(|e| {
        if e.as_database_error()
            .is_some_and(sqlx::error::DatabaseError::is_unique_violation)
        {
            StatusCode::CONFLICT
        } else {
            ERR(e)
        }
    })?;
    Ok(Redirect::to(&state.path("/users")))
}
async fn delete_user(State(state): State<Web>, Path(id): Path<i64>) -> WebResult<Redirect> {
    if id == 1 {
        return Err(StatusCode::FORBIDDEN);
    }
    if id < 1 || state.db.user(id).await.map_err(internal)?.is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    state.db.delete_user(id).await.map_err(internal)?;
    Ok(Redirect::to(&state.path("/users")))
}
