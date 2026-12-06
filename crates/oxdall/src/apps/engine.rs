use std::collections::BTreeMap;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{
    Method, StatusCode,
    cookie::Jar,
    header::{self, HeaderMap, HeaderName, HeaderValue},
};
use serde::Serialize;
use serde_json::{Value, json};
use url::Url;

use super::{
    policy::{ConnectorError, MAX_BODY, POLL_TIMEOUT, Poll, Reply},
    spec::{
        self, AppSpec, Auth, Body, Capture, Condition, ConditionOp, Config, FilterOp, Format, Reduce, Step,
        text,
    },
};

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Status {
    Active,
    Inactive,
}

#[derive(Serialize)]
pub(crate) struct StatPair {
    label: String,
    value: String,
}

#[derive(Serialize)]
pub(crate) struct StatTile {
    pub status: Status,
    pub pairs: Vec<StatPair>,
}

pub(crate) enum Data {
    Json(Value),
    Xml(String),
}

impl Data {
    pub(crate) fn get(&self, path: &str) -> Option<Value> {
        match self {
            Self::Json(value) => at(value, path).cloned(),
            Self::Xml(xml) => xml_at(xml, path).map(Value::String),
        }
    }
}

pub(crate) async fn run(
    spec: &AppSpec,
    config: &Config,
    base: Url,
    allow_internal: bool,
    global_ignore_tls: bool,
    testing: bool,
) -> Result<StatTile, ConnectorError> {
    let mut poll = Poll {
        base,
        jar: spec.cookies.then(Jar::default),
        allow_internal,
        ignore_tls: global_ignore_tls || spec::truth(config.get("ignore_tls")),
        remaining: MAX_BODY,
    };
    let deadline = tokio::time::Instant::now() + POLL_TIMEOUT;
    tokio::time::timeout_at(deadline, async {
        let mut token = None;
        let mut results = BTreeMap::new();
        if let Some(login) = &spec.login
            && applies(login.when.as_ref(), config)
        {
            let (data, captured) = call(&mut poll, login, config, None).await?;
            token = captured;
            results.insert(login.id.as_str(), data);
        }
        let steps = if testing && !spec.test.is_empty() {
            &spec.test
        } else {
            &spec.poll
        };
        // Leave time for best-effort logout even if a session's stats request stalls.
        let result = if spec.logout.is_some() && token.is_some() {
            tokio::time::timeout_at(
                deadline - std::time::Duration::from_secs(2),
                sequence(steps, &mut poll, config, token.as_deref(), &mut results),
            )
            .await
            .unwrap_or(Err(ConnectorError::Timeout))
        } else {
            sequence(steps, &mut poll, config, token.as_deref(), &mut results).await
        };
        if let Some(logout) = &spec.logout
            && applies(logout.when.as_ref(), config)
            && token.is_some()
        {
            let _ = call(&mut poll, logout, config, token.as_deref()).await;
        }
        result?;
        if testing && results.is_empty() {
            return Err(ConnectorError::Response);
        }
        Ok(render(spec, config, results))
    })
    .await
    .map_err(|_| ConnectorError::Timeout)?
}

async fn sequence<'a>(
    steps: &'a [Step],
    poll: &mut Poll,
    config: &Config,
    token: Option<&str>,
    results: &mut BTreeMap<&'a str, Data>,
) -> Result<(), ConnectorError> {
    for step in steps.iter().filter(|s| applies(s.when.as_ref(), config)) {
        results.insert(&step.id, call(poll, step, config, token).await?.0);
    }
    Ok(())
}

async fn call(
    poll: &mut Poll,
    step: &Step,
    config: &Config,
    token: Option<&str>,
) -> Result<(Data, Option<String>), ConnectorError> {
    let mut path = step.path.clone();
    if let Some((prefix, placeholder)) = step.path.split_once('{') {
        let (field, tail) = placeholder.split_once('}').ok_or(ConnectorError::Destination)?;
        let value = scalar(config.get(field))
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or(ConnectorError::Destination)?;
        path = format!("{prefix}{value}{tail}");
    }
    let mut url = poll.base.join(&path).map_err(|_| ConnectorError::Destination)?;
    let method = match step.method {
        spec::Method::Get => Method::GET,
        spec::Method::Post => Method::POST,
        spec::Method::Delete => Method::DELETE,
    };
    let mut headers = HeaderMap::new();
    if matches!(step.response, spec::ResponseType::Json) {
        headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    }
    for auth in &step.auth {
        match auth {
            Auth::Header {
                name,
                field,
                prefix,
                suffix,
                encode,
                when,
            } if applies(when.as_ref(), config) => {
                let v = required(config, field)?;
                let v = if *encode {
                    url::form_urlencoded::byte_serialize(v.as_bytes()).collect::<String>()
                } else {
                    v.to_owned()
                };
                insert(
                    &mut headers,
                    name,
                    &format!(
                        "{}{v}{}",
                        prefix.as_deref().unwrap_or(""),
                        suffix.as_deref().unwrap_or("")
                    ),
                )?;
            }
            Auth::Header { .. } => {}
            Auth::Query {
                name,
                field,
                optional,
            } => {
                if let Some(v) = text(config.get(field)).filter(|v| !v.is_empty()) {
                    url.query_pairs_mut().append_pair(name, v);
                } else if !optional {
                    return Err(ConnectorError::Login);
                }
            }
            Auth::Basic {
                username,
                password,
                optional,
            } => {
                let user = text(config.get(username)).unwrap_or_default();
                let pass = text(config.get(password)).unwrap_or_default();
                if !optional || !user.is_empty() || !pass.is_empty() {
                    let encoded = STANDARD.encode(format!("{user}:{pass}"));
                    insert(&mut headers, "authorization", &format!("Basic {encoded}"))?;
                }
            }
            Auth::Bearer { token: field } => {
                let v = if field == "session" {
                    token.ok_or(ConnectorError::Login)?
                } else {
                    required(config, field)?
                };
                insert(&mut headers, "authorization", &format!("Bearer {v}"))?;
            }
            Auth::SessionHeader { name } => insert(&mut headers, name, token.ok_or(ConnectorError::Login)?)?,
        }
    }
    let body = step
        .body
        .as_ref()
        .map(|body| request_body(body, &poll.base, config, token, &mut headers))
        .transpose()?;
    let mut reply = poll
        .request(method.clone(), url.clone(), headers.clone(), body.clone())
        .await?;
    if reply.status == StatusCode::CONFLICT
        && let Some(name) = &step.challenge_header
    {
        let challenge = trusted_header(&reply, name)?.to_owned();
        insert(&mut headers, name, &challenge)?;
        reply = poll.request(method, url, headers, body).await?;
    }
    if !reply.status.is_success() {
        return Err(ConnectorError::Request);
    }
    let data = decode(&reply.bytes, &step.response)?;
    if let Some(check) = &step.check {
        let actual = data.get(&check.path).filter(|v| !v.is_null());
        let valid = if check.absent {
            actual.is_none()
        } else if let Some(expected) = &check.equals {
            actual.as_ref().is_some_and(|v| equal(v, expected))
        } else {
            actual.is_some_and(|v| v.as_str().is_none_or(|v| !v.trim().is_empty()))
        };
        if !valid {
            return Err(ConnectorError::Login);
        }
    }
    let captured = match &step.capture {
        Some(_) if !reply.same_origin => return Err(ConnectorError::Destination),
        Some(Capture::Header { name }) => Some(trusted_header(&reply, name)?.to_owned()),
        Some(Capture::Json { path }) => Some(
            data.get(path)
                .and_then(|v| v.as_str().map(str::to_owned))
                .filter(|v| !v.is_empty() && v.len() <= 8192)
                .ok_or(ConnectorError::Login)?,
        ),
        None => None,
    };
    Ok((data, captured))
}

fn trusted_header<'a>(reply: &'a Reply, name: &str) -> Result<&'a str, ConnectorError> {
    if !reply.same_origin {
        return Err(ConnectorError::Destination);
    }
    reply
        .headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty() && v.len() <= 8192)
        .ok_or(ConnectorError::Login)
}

fn required<'a>(config: &'a Config, field: &str) -> Result<&'a str, ConnectorError> {
    text(config.get(field))
        .filter(|v| !v.is_empty())
        .ok_or(ConnectorError::Login)
}

fn insert(headers: &mut HeaderMap, name: &str, value: &str) -> Result<(), ConnectorError> {
    let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| ConnectorError::Request)?;
    let mut value = HeaderValue::from_str(value).map_err(|_| ConnectorError::Login)?;
    value.set_sensitive(true);
    headers.insert(name, value);
    Ok(())
}

fn request_body(
    body: &Body,
    base: &Url,
    config: &Config,
    token: Option<&str>,
    headers: &mut HeaderMap,
) -> Result<Vec<u8>, ConnectorError> {
    let (mime, bytes) = match body {
        Body::Form {
            fields,
            origin_headers,
        } => {
            if *origin_headers {
                insert(headers, "origin", &base.origin().ascii_serialization())?;
                insert(headers, "referer", base.as_str())?;
            }
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            for key in fields {
                form.append_pair(key, text(config.get(key)).ok_or(ConnectorError::Login)?);
            }
            ("application/x-www-form-urlencoded", form.finish().into_bytes())
        }
        Body::Json { fields, session } => {
            let mut object = Config::new();
            for key in fields {
                // Specs can rename a legacy form key in the outbound JSON.
                let (out, field) = key.split_once('=').unwrap_or((key, key));
                object.insert(out.into(), json!(text(config.get(field)).unwrap_or_default()));
            }
            if let Some(key) = session {
                object.insert(key.clone(), json!(token.ok_or(ConnectorError::Login)?));
            }
            ("application/json", Value::Object(object).to_string().into_bytes())
        }
        Body::StaticJson { value } => ("application/json", value.as_bytes().to_vec()),
    };
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    Ok(bytes)
}

pub(crate) fn decode(bytes: &[u8], kind: &spec::ResponseType) -> Result<Data, ConnectorError> {
    if bytes.len() > MAX_BODY {
        return Err(ConnectorError::Response);
    }
    Ok(match kind {
        spec::ResponseType::Json => {
            Data::Json(serde_json::from_slice(bytes).map_err(|_| ConnectorError::Response)?)
        }
        spec::ResponseType::Text => Data::Json(json!(
            std::str::from_utf8(bytes).map_err(|_| ConnectorError::Response)?
        )),
        spec::ResponseType::Xml => {
            let xml = std::str::from_utf8(bytes).map_err(|_| ConnectorError::Response)?;
            xml_doc(xml).ok_or(ConnectorError::Response)?;
            Data::Xml(xml.to_owned())
        }
        spec::ResponseType::Empty => Data::Json(Value::Null),
    })
}

fn scalar(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => Some(s.clone()),
        v @ (Value::Bool(_) | Value::Number(_)) => Some(v.to_string()),
        _ => None,
    }
}

fn applies(condition: Option<&Condition>, config: &Config) -> bool {
    condition.is_none_or(|c| {
        let v = config.get(&c.field);
        let s = scalar(v);
        match c.op {
            ConditionOp::Eq => s.as_deref() == Some(&c.value),
            ConditionOp::Present => s.is_some_and(|s| !s.is_empty()),
            ConditionOp::Absent => s.is_none_or(|s| s.is_empty()),
            ConditionOp::Positive => s.and_then(|s| s.parse::<u32>().ok()).is_some_and(|n| n > 0),
            ConditionOp::Contains => v
                .and_then(Value::as_array)
                .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(&c.value))),
        }
    })
}

// Bounded child paths only: dotted keys, optional '$' root, and numeric array indexes.
fn at<'a>(mut value: &'a Value, path: &str) -> Option<&'a Value> {
    let path = path.strip_prefix('$').unwrap_or(path).trim_start_matches('.');
    for part in path.split(['.', '[', ']']).filter(|p| !p.is_empty()) {
        value = if value.is_array() {
            value.get(part.parse::<usize>().ok()?)?
        } else {
            value.get(part)?
        };
    }
    Some(value)
}

fn xml_doc(xml: &str) -> Option<roxmltree::Document<'_>> {
    roxmltree::Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 100_000,
            ..Default::default()
        },
    )
    .ok()
}

fn xml_at(xml: &str, path: &str) -> Option<String> {
    let doc = xml_doc(xml)?;
    let mut node = doc.root_element();
    let mut parts = path
        .trim_start_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .peekable();
    if parts.peek() == Some(&node.tag_name().name()) {
        parts.next();
    }
    for part in parts {
        if let Some(attr) = part.strip_prefix('@') {
            return node.attribute(attr).map(str::to_owned);
        }
        node = node.children().find(|child| child.has_tag_name(part))?;
    }
    node.text().map(str::to_owned)
}

fn equal(a: &Value, b: &Value) -> bool {
    a == b
        || match (num(a), num(b)) {
            (Some(a), Some(b)) => (a - b).abs() < f64::EPSILON,
            _ => false,
        }
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|v: &f64| v.is_finite())
}

fn render(spec: &AppSpec, config: &Config, results: BTreeMap<&str, Data>) -> StatTile {
    let mut active = spec.active_on.iter().any(|id| results.contains_key(id.as_str()))
        || spec.active_values.iter().any(|active| {
            results
                .get(active.step.as_str())
                .and_then(|d| d.get(&active.path))
                .as_ref()
                .and_then(num)
                .is_some_and(|v| v > 0.0)
        });
    let mut pairs = Vec::new();
    for pair in spec.pairs.iter().filter(|p| applies(p.when.as_ref(), config)) {
        let Some(data) = results.get(pair.step.as_str()) else {
            continue;
        };
        let path = pair
            .path_field
            .as_deref()
            .and_then(|key| {
                let value = config.get(key)?;
                spec.fields.iter().find(|f| f.key == key && f.accepts(value))?;
                value.as_str()
            })
            .unwrap_or(&pair.path);
        let mut value = data.get(path);
        if let Some(reduce) = &pair.reduce {
            value = value.map(|value| {
                let Some(rows) = value.as_array() else {
                    return value;
                };
                let rows = rows.iter().filter(|row| {
                    pair.filters.iter().all(|f| {
                        let Some(v) = at(row, &f.path) else { return false };
                        let matches = equal(v, &f.value);
                        match f.op {
                            FilterOp::FilterEq => matches,
                            FilterOp::FilterNe => !matches,
                        }
                    })
                });
                match reduce {
                    Reduce::Count => json!(rows.count()),
                    Reduce::Sum | Reduce::FirstSnapshotSum => json!(
                        rows.filter_map(|row| {
                            let row = if matches!(reduce, Reduce::FirstSnapshotSum) {
                                at(row, "Snapshots[0]")?
                            } else {
                                row
                            };
                            let value = at(row, pair.sum_path.as_deref().unwrap_or(""))?;
                            num(value)
                        })
                        .sum::<f64>()
                    ),
                }
            });
        }
        let Some(value) = value.filter(|v| !v.is_null()).or_else(|| pair.fallback.clone()) else {
            continue;
        };
        let number = num(&value)
            .map(|v| v * pair.factor.unwrap_or(1.0) + pair.offset.unwrap_or_default())
            .filter(|v| v.is_finite());
        active |= number.is_some_and(|v| v > 0.0) && spec.active_when.contains(&pair.id);
        let label = pair
            .label_path
            .as_deref()
            .and_then(|p| scalar(data.get(p).as_ref()))
            .unwrap_or_else(|| pair.label.clone());
        let formatted = if matches!(pair.format, Format::RawText) {
            scalar(Some(&value)).unwrap_or_default()
        } else if let Some(v) = number {
            format_number(&pair.format, v)
        } else {
            continue;
        };
        pairs.push(StatPair {
            label: label.chars().take(128).collect(),
            value: formatted.chars().take(256).collect(),
        });
    }
    StatTile {
        status: if active { Status::Active } else { Status::Inactive },
        pairs,
    }
}

fn format_number(format: &Format, value: f64) -> String {
    match format {
        Format::Number | Format::RawText => grouped(value),
        Format::Bytes | Format::RateBytes => {
            let units = ["B", "kB", "MB", "GB", "TB", "PB"];
            let mut n = value;
            let unit = units
                .iter()
                .find(|_| {
                    if n.abs() < 1000.0 {
                        true
                    } else {
                        n /= 1000.0;
                        false
                    }
                })
                .unwrap_or(&"EB");
            let number = if *unit == "B" {
                format!("{n:.0}")
            } else {
                format!("{n:.2}")
            };
            let rate = if matches!(format, Format::RateBytes) {
                "/s"
            } else {
                ""
            };
            format!("{number} {unit}{rate}")
        }
        Format::Gib => format!("{:.2}GiB", value / 1_073_741_824.0),
        Format::Duration => {
            let seconds = value as u64;
            format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
        }
        Format::Percent => format!("{value:.1}%"),
        Format::Compact => {
            let mut scaled = value;
            let mut rank = 0;
            let units = ["", "k", "M", "G"];
            while scaled.abs() > 1000.0 && rank + 1 < units.len() {
                scaled /= 1000.0;
                rank += 1;
            }
            if rank > 0 && scaled < 10.0 {
                format!("{scaled:.1}{}", units[rank])
            } else {
                format!("{}{}", grouped(scaled), units[rank])
            }
        }
    }
}

fn grouped(value: f64) -> String {
    let raw = format!("{value:.0}");
    let digits = raw.trim_start_matches('-');
    let mut out = String::new();
    if value.is_sign_negative() {
        out.push('-');
    }
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
