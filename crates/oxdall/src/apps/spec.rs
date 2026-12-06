use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Map, Value, json};
use url::Url;

use super::{catalog::Catalog, policy};

pub(crate) type Config = Map<String, Value>;

macro_rules! embedded {
    ($($name:literal),+ $(,)?) => {
        &[$(include_str!(concat!("../../apps/specs/", $name, ".toml"))),+]
    };
}

const SPECS: &[&str] = embedded![
    "sonarr",
    "radarr",
    "prowlarr",
    "bazarr",
    "plex",
    "jellyfin",
    "tautulli",
    "seerr",
    "jellyseerr",
    "overseerr",
    "qbittorrent",
    "sabnzbd",
    "transmission",
    "pihole",
    "adguardhome",
    "portainer",
    "immich",
];

#[derive(Default)]
pub(crate) struct Specs(BTreeMap<String, AppSpec>);

impl Specs {
    pub fn load(catalog: &Catalog) -> crate::Result<Self> {
        let invalid = || crate::OxdallError::InvalidConfig {
            key: "embedded connector specifications".into(),
        };
        let mut specs = BTreeMap::new();
        let mut names = BTreeSet::new();
        for text in SPECS {
            let spec: AppSpec = toml::from_str(text).map_err(|_| invalid())?;
            if !catalog
                .get(&spec.appid)
                .is_some_and(|app| app.enhanced && app.class == spec.name)
                || !names.insert(spec.name.clone())
                || spec.poll.is_empty()
                || spec.poll.len() > 4
                || spec.test.len() > 4
                || specs.insert(spec.appid.clone(), spec).is_some()
            {
                return Err(invalid());
            }
        }
        Ok(Self(specs))
    }

    pub fn by_id(&self, id: &str) -> Option<&AppSpec> {
        self.0.get(id)
    }

    pub fn by_view(&self, name: &str) -> Option<&AppSpec> {
        let key = name.strip_suffix(".config").unwrap_or(name);
        self.0.values().find(|spec| spec.name == key)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AppSpec {
    pub appid: String,
    pub name: String,
    pub default_port: Option<u16>,
    #[serde(default)]
    pub root_path: bool,
    #[serde(default)]
    pub cookies: bool,
    pub fields: Vec<Field>,
    pub poll: Vec<Step>,
    #[serde(default)]
    pub test: Vec<Step>,
    pub login: Option<Step>,
    pub logout: Option<Step>,
    #[serde(default)]
    pub pairs: Vec<Pair>,
    #[serde(default)]
    pub active_when: Vec<String>,
    #[serde(default)]
    pub active_on: Vec<String>,
    #[serde(default)]
    pub active_values: Vec<ActiveValue>,
}

impl AppSpec {
    pub fn base(&self, config: &Config, launcher: &str) -> Option<Url> {
        let raw = text(config.get("override_url")).filter(|v| !v.is_empty());
        let mut base = policy::destination(raw.unwrap_or(launcher), self.default_port)?;
        if self.root_path {
            base.set_path("/");
        }
        Some(base)
    }

    pub fn defaults(&self, values: &mut Config) {
        for field in &self.fields {
            if let Some(default) = &field.default {
                values.entry(field.key.clone()).or_insert_with(|| json!(default));
            }
        }
    }

    pub fn form(&self) -> Value {
        let fields = self.fields.iter().map(|field| {
            let options = field.options.iter().map(|option| json!({"value": option.value, "label": option.label})).collect::<Vec<_>>();
            json!({"name":field.key,"label":field.label,"input_type":field.kind.input_type(),
                "checkbox":field.kind == FieldType::Checkbox,"select":matches!(field.kind, FieldType::Select | FieldType::MultiSelect),
                "multiple":field.kind == FieldType::MultiSelect,"hidden":field.kind == FieldType::Hidden,
                "value":field.default.as_deref().unwrap_or_default(),"options":options})
        }).collect::<Vec<_>>();
        json!({"appid":self.appid,"fields":fields})
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Field {
    pub key: String,
    label: String,
    pub kind: FieldType,
    default: Option<String>,
    #[serde(default)]
    options: Vec<OptionField>,
}

impl Field {
    pub fn accepts(&self, value: &Value) -> bool {
        let allowed = |v: &Value| {
            self.options.iter().any(|option| {
                v.as_str().is_some_and(|s| option.value == s)
                    || v.as_i64().is_some_and(|n| option.value.parse::<i64>() == Ok(n))
            })
        };
        match self.kind {
            FieldType::Select => allowed(value),
            FieldType::MultiSelect => value
                .as_array()
                .is_some_and(|a| a.len() <= self.options.len() && a.iter().all(allowed)),
            FieldType::Checkbox | FieldType::Hidden => {
                value.is_boolean()
                    || matches!(value.to_string().as_str(), "0" | "1" | "null")
                    || matches!(value.as_str(), Some("0" | "1" | "true" | "false" | "on" | ""))
            }
            FieldType::Integer => {
                text(Some(value)).is_some_and(|s| s.is_empty() || s.parse::<u32>().is_ok())
                    || value.as_u64().is_some_and(|v| v <= u64::from(u32::MAX))
            }
            _ => {
                value.as_str().is_some_and(|s| s.len() <= 2048)
                    || (self.kind == FieldType::Secret && value.is_null())
            }
        }
    }
}

#[derive(Deserialize)]
struct OptionField {
    value: String,
    label: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FieldType {
    Text,
    Url,
    Secret,
    Integer,
    Checkbox,
    Select,
    MultiSelect,
    Hidden,
}

impl FieldType {
    fn input_type(self) -> &'static str {
        match self {
            Self::Text | Self::Select | Self::MultiSelect => "text",
            Self::Url => "url",
            Self::Secret => "password",
            Self::Integer => "number",
            Self::Checkbox => "checkbox",
            Self::Hidden => "hidden",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Step {
    pub id: String,
    pub path: String,
    #[serde(default)]
    pub method: Method,
    #[serde(default)]
    pub response: ResponseType,
    pub when: Option<Condition>,
    #[serde(default)]
    pub auth: Vec<Auth>,
    pub body: Option<Body>,
    pub challenge_header: Option<String>,
    pub capture: Option<Capture>,
    pub check: Option<Check>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Method {
    #[default]
    Get,
    Post,
    Delete,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ResponseType {
    #[default]
    Json,
    Xml,
    Text,
    Empty,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Condition {
    pub field: String,
    pub op: ConditionOp,
    #[serde(default)]
    pub value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ConditionOp {
    Eq,
    Present,
    Absent,
    Positive,
    Contains,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "type", rename_all = "snake_case")]
pub(crate) enum Auth {
    Header {
        name: String,
        field: String,
        prefix: Option<String>,
        suffix: Option<String>,
        #[serde(default)]
        encode: bool,
        when: Option<Condition>,
    },
    Query {
        name: String,
        field: String,
        #[serde(default)]
        optional: bool,
    },
    Basic {
        username: String,
        password: String,
        #[serde(default)]
        optional: bool,
    },
    Bearer {
        token: String,
    },
    SessionHeader {
        name: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "type", rename_all = "snake_case")]
pub(crate) enum Body {
    Form {
        fields: Vec<String>,
        #[serde(default)]
        origin_headers: bool,
    },
    Json {
        fields: Vec<String>,
        #[serde(default)]
        session: Option<String>,
    },
    StaticJson {
        value: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "type", rename_all = "snake_case")]
pub(crate) enum Capture {
    Json { path: String },
    Header { name: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Check {
    #[serde(default)]
    pub path: String,
    pub equals: Option<Value>,
    #[serde(default)]
    pub absent: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActiveValue {
    pub step: String,
    pub path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pair {
    pub id: String,
    pub step: String,
    #[serde(default)]
    pub path: String,
    pub path_field: Option<String>,
    pub label: String,
    pub label_path: Option<String>,
    pub when: Option<Condition>,
    #[serde(default)]
    pub filters: Vec<Filter>,
    pub reduce: Option<Reduce>,
    pub sum_path: Option<String>,
    pub factor: Option<f64>,
    pub offset: Option<f64>,
    pub fallback: Option<Value>,
    #[serde(default)]
    pub format: Format,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Filter {
    pub path: String,
    pub op: FilterOp,
    pub value: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FilterOp {
    FilterEq,
    FilterNe,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reduce {
    Count,
    Sum,
    FirstSnapshotSum,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Format {
    #[default]
    Number,
    Bytes,
    RateBytes,
    Gib,
    Duration,
    Percent,
    RawText,
    Compact,
}

pub(crate) fn text(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str)
}

pub(crate) fn truth(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)))
        || value.and_then(Value::as_u64) == Some(1)
        || matches!(text(value), Some("1" | "true" | "on"))
}

pub(crate) fn parse_spec_toml(source: &str) -> bool {
    toml::from_str::<AppSpec>(source).is_ok()
}
