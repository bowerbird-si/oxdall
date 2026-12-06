use axum::{
    http::StatusCode,
    response::{Html, IntoResponse, Response},
};
use oxblade::{
    engine::{Environment, RequestContext},
    loader::MemoryLoader,
    value::Value,
};
use serde::Serialize;

use crate::i18n::Catalog;

use super::{Web, WebResult, auth::Access, dashboard::icon_url, internal};

mod registry {
    include!("view_registry.rs");
}

pub(super) fn environment(catalog: Catalog) -> Environment<MemoryLoader> {
    let loader = registry::TEMPLATES
        .iter()
        .fold(MemoryLoader::new(), |loader, &(name, source)| {
            loader.view(name, source)
        });
    Environment::builder(loader).translator(catalog).build()
}

#[derive(Serialize)]
struct Layout<'a> {
    locale: &'a str,
    base: String,
    home: String,
    csrf: &'a str,
    page_title: &'a str,
    profile: i64,
    writable: bool,
    admin: bool,
    authenticated: bool,
    launcher: bool,
    background: String,
    custom_css: bool,
    custom_js: bool,
}

pub(super) async fn render(
    state: &Web,
    access: &Access,
    name: &str,
    title: &str,
    details: &serde_json::Value,
) -> WebResult<Response> {
    let display = !matches!(name, "auth.login" | "userselect");
    let display_custom = display && (access.writable || name == "welcome");
    let mut background = String::new();
    let mut custom_css = false;
    let mut custom_js = false;
    if display_custom {
        let setting = |key| state.db.effective_key(key, access.profile);
        if matches!(
            setting("trianglify").await.map_err(internal)?.as_deref(),
            Some("1" | "true")
        ) {
            let seed = setting("trianglify_seed")
                .await
                .map_err(internal)?
                .unwrap_or_else(|| "heimdall".into());
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("seed", &seed)
                .finish();
            background = state.path(&format!("/background/geometric.svg?{query}"));
        } else {
            let image = setting("background_image").await.map_err(internal)?;
            background = icon_url(state, image.as_deref(), "backgrounds");
        }
        // Keep intentional custom styles and scripts outside the HTML parser.
        custom_css = setting("custom_css")
            .await
            .map_err(internal)?
            .is_some_and(|s| !s.is_empty());
        custom_js = setting("custom_js")
            .await
            .map_err(internal)?
            .is_some_and(|s| !s.is_empty());
    }
    let saved = state
        .db
        .effective_setting(5, access.profile)
        .await
        .map_err(internal)?;
    let negotiated = state.catalog.for_request(&access.accept_language);
    let locale = saved
        .as_deref()
        .and_then(|v| state.catalog.resolve(v))
        .unwrap_or_else(|| negotiated.locale());
    let layout = Layout {
        locale,
        base: state.path(""),
        home: state.path("/"),
        csrf: &access.csrf,
        page_title: title,
        profile: access.profile,
        writable: access.writable,
        admin: access.writable && access.profile == 1,
        authenticated: access.protected && access.writable,
        launcher: display,
        background,
        custom_css,
        custom_js,
    };
    let mut data = serde_json::to_value(layout).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if let Some(obj) = data.as_object_mut() {
        obj.extend(defaults());
        if let Some(details) = details.as_object() {
            obj.extend(details.clone());
        }
    }
    let fields = data
        .as_object()
        .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?
        .iter()
        .map(|(key, value)| (key.clone(), Value::Json(value)))
        .collect();
    let request = RequestContext {
        locale: Some(locale.into()),
        ..Default::default()
    };
    let markup = state
        .views
        .render_layers(name, [fields], &request, None)
        .map_err(|_| {
            eprintln!("could not render view {name}");
            StatusCode::INTERNAL_SERVER_ERROR
        })?;
    Ok(Html(markup).into_response())
}

fn defaults() -> serde_json::Map<String, serde_json::Value> {
    let mut defaults = serde_json::Map::new();
    for key in [
        "username",
        "action",
        "clear",
        "item_id",
        "title",
        "title_value",
        "url",
        "colour",
        "icon",
        "icon_url",
        "appdescription",
        "value",
        "avatar",
        "email",
        "autologin",
        "new",
        "trash_path",
        "list_path",
        "target",
    ] {
        defaults.insert(key.into(), serde_json::json!(""));
    }
    for key in [
        "empty",
        "grouped",
        "search_enabled",
        "is_items",
        "trash",
        "editing",
        "unported",
        "pinned",
        "public_front",
        "checkbox",
        "textarea",
        "image",
        "select",
        "checked",
    ] {
        defaults.insert(key.into(), serde_json::json!(false));
    }
    for key in [
        "entries",
        "groups",
        "options",
        "providers",
        "profiles",
        "tags",
        "applications",
        "fields",
        "pairs",
        "apps",
        "categories",
        "all_apps",
    ] {
        defaults.insert(key.into(), serde_json::json!([]));
    }
    defaults.insert("preview".into(), serde_json::Value::Null);
    defaults
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn embedded_views_render_under_root_and_subpath() {
        let env = environment(Catalog::embedded().unwrap());
        assert_eq!(registry::TEMPLATES.len(), 40);
        for base in ["", "/heimdall"] {
            let item = json!({"title":"<tile>","id":9,"name":"<user>","label":"app.dashboard","username":"<user>",
                "edit":format!("{base}/items/9/edit"),"link":format!("{base}/items"),"selected":true,
                "path":format!("{base}/userselect/9"),"colour":"#233445","icon":"","live":true,
                "is_tag":false,"contrast":"","pin":"/pin","pinned":true,"description":"<description>",
                "deletable":true,"delete":"/delete","restore":"/restore","key":"key","value":"value","email":"a@example.test"});
            let mut context = defaults();
            context.extend(json!({"locale":"en","base":base,"home":format!("{base}/"),"csrf":"signed","page_title":"Oxdall","writable":true,
                "admin":true,"authenticated":true,"launcher":true,"is_items":true,"search_enabled":true,
                "background":"","profile":1,"custom_css":true,"custom_js":true,
                "entries":[item],"groups":[{"title":"app.settings.system","entries":[item]}],"options":[item],"providers":[item],"profiles":[item],"tags":[item],"applications":[item],
                "apps":[item],"all_apps":[item],"grouped":true,"categories":[{"title":"Test","id":1,"apps":[item]}],
                "app":item,"tag":item,"preview":item}).as_object().unwrap().clone());
            let data = serde_json::Value::Object(context);
            for &(name, _) in registry::TEMPLATES {
                let html = env
                    .render_json(name, &data)
                    .unwrap_or_else(|e| panic!("{name}: {e}"));
                assert!(!html.contains("RUST-BLADE-TODO"), "{name}");
                if name == "welcome" {
                    assert!(html.contains(&format!("{base}/assets/app.css")), "{html}");
                }
            }
        }
    }
}
