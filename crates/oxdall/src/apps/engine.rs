use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{
    Method, StatusCode,
    cookie::Jar,
    header::{self, HeaderMap, HeaderName, HeaderValue},
};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::time::Instant;
use url::Url;

use super::{
    adapters,
    policy::{ConnectorError, MAX_BODY, POLL_TIMEOUT, Poll, Reply, safe_segment},
    responses,
    spec::{
        self, AppSpec, Auth, Body, Capture, Condition, ConditionOp, Config, Filter, FilterOp, Format, Metric,
        Reduce, Step, text,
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

const MAX_FANOUT: usize = 16;

pub(crate) enum Data {
    Json(Value),
    Xml(String),
    Soap(String),
}

impl Data {
    pub(crate) fn get(&self, path: &str) -> Option<Value> {
        match self {
            Self::Json(value) => at(value, path).cloned(),
            Self::Xml(xml) => xml_at(xml, path).map(Value::String),
            Self::Soap(xml) => soap_at(xml, path).map(Value::String),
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
    let deadline = Instant::now() + POLL_TIMEOUT;
    tokio::time::timeout_at(deadline, async {
        if let Some(results) = adapters::run(&spec.appid, &mut poll, config, testing, deadline).await? {
            return Ok(render(spec, config, results));
        }
        let mut token = None;
        let mut results = BTreeMap::new();
        if let Some(login) = &spec.login
            && applies(login.when.as_ref(), config)
        {
            let (data, captured) = call(&mut poll, login, config, None, None).await?;
            token = captured;
            results.insert(login.id.as_str(), data);
        }
        if testing && spec.login_test_only {
            return if results.is_empty() {
                Err(ConnectorError::Login)
            } else {
                Ok(render(spec, config, results))
            };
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
                sequence(steps, &mut poll, config, token.as_deref(), &mut results, deadline),
            )
            .await
            .unwrap_or(Err(ConnectorError::Timeout))
        } else {
            sequence(steps, &mut poll, config, token.as_deref(), &mut results, deadline).await
        };
        if let Some(logout) = &spec.logout
            && applies(logout.when.as_ref(), config)
            && token.is_some()
        {
            let _ = call(&mut poll, logout, config, token.as_deref(), None).await;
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
    deadline: Instant,
) -> Result<(), ConnectorError> {
    for step in steps.iter().filter(|s| applies(s.when.as_ref(), config)) {
        let data = if let Some(fanout) = &step.fanout {
            let list = results
                .get(fanout.source.as_str())
                .and_then(|d| d.get(&fanout.list));
            let configured = fanout.configured.as_deref().and_then(|key| text(config.get(key)));
            let candidates: Box<dyn Iterator<Item = &str> + Send> =
                if let Some(list) = configured.filter(|s| !s.trim().is_empty()) {
                    Box::new(list.split(',').map(str::trim))
                } else {
                    Box::new(
                        list.as_ref()
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(|row| at(row, &fanout.identifier).and_then(Value::as_str)),
                    )
                };
            let mut seen = BTreeSet::new();
            let mut rows = Vec::new();
            let mut attempted = 0usize;
            let mut succeeded = 0usize;
            for segment in candidates
                .filter(|s| safe_segment(s) && seen.insert(*s))
                .take(MAX_FANOUT)
            {
                if Instant::now() >= deadline {
                    return Err(ConnectorError::Timeout);
                }
                attempted += 1;
                let result = call(poll, step, config, token, Some(segment)).await;
                if Instant::now() >= deadline {
                    return Err(ConnectorError::Timeout);
                }
                let data = match result {
                    Ok((data, _)) => {
                        succeeded += 1;
                        data
                    }
                    Err(ConnectorError::Request | ConnectorError::Response | ConnectorError::Timeout) => {
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                match data.get(&fanout.collect) {
                    Some(Value::Array(items)) => rows.extend(items),
                    Some(item) if !item.is_null() => rows.push(item),
                    _ => {}
                }
            }
            if (attempted > 0 && succeeded == 0) || (fanout.require_results && rows.is_empty()) {
                return Err(ConnectorError::Response);
            }
            Data::Json(Value::Array(rows))
        } else {
            call(poll, step, config, token, None).await?.0
        };
        results.insert(&step.id, data);
    }
    Ok(())
}

async fn call(
    poll: &mut Poll,
    step: &Step,
    config: &Config,
    token: Option<&str>,
    segment: Option<&str>,
) -> Result<(Data, Option<String>), ConnectorError> {
    let mut path = step.path.clone();
    if let Some((prefix, placeholder)) = step.path.split_once('{') {
        let (field, tail) = placeholder.split_once('}').ok_or(ConnectorError::Destination)?;
        let value = if field == "segment" {
            segment.map(str::to_owned)
        } else if let Some(key) = field.strip_suffix(":segment") {
            scalar(config.get(key))
        } else {
            scalar(config.get(field))
                .and_then(|v| v.parse::<u32>().ok())
                .map(|v| v.to_string())
        }
        .filter(|v| safe_segment(v))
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
    if matches!(
        step.response,
        spec::ResponseType::Json | spec::ResponseType::JsonArrayOrData
    ) {
        headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    }
    for auth in &step.auth {
        match auth {
            Auth::StaticHeader { name, value } => insert(&mut headers, name, value)?,
            Auth::JoinedHeader {
                name,
                prefix,
                fields,
                separator,
            } => {
                let parts = fields
                    .iter()
                    .map(|field| required(config, field))
                    .collect::<Result<Vec<_>, _>>()?;
                insert(&mut headers, name, &format!("{prefix}{}", parts.join(separator)))?;
            }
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

pub(super) fn trusted_header<'a>(reply: &'a Reply, name: &str) -> Result<&'a str, ConnectorError> {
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

pub(super) fn required<'a>(config: &'a Config, field: &str) -> Result<&'a str, ConnectorError> {
    text(config.get(field))
        .filter(|v| !v.is_empty())
        .ok_or(ConnectorError::Login)
}

pub(super) fn insert(headers: &mut HeaderMap, name: &str, value: &str) -> Result<(), ConnectorError> {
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
        Body::JsonRpc {
            method,
            params,
            fields,
            legacy,
        } => {
            let mut args: Vec<Value> = params
                .as_deref()
                .map_or_else(|| Ok(Vec::new()), serde_json::from_str)
                .map_err(|_| ConnectorError::Request)?;
            for field in fields {
                args.push(json!(required(config, field)?));
            }
            let mut rpc = json!({"method": method, "params": args, "id": 1});
            if !legacy {
                rpc["jsonrpc"] = json!("2.0");
            }
            ("application/json", rpc.to_string().into_bytes())
        }
        Body::XmlRpc { method, fields } => {
            let mut xml = format!(
                "<methodCall><methodName>{}</methodName><params>",
                xml_escape(method)
            );
            for field in fields {
                let value = xml_escape(required(config, field)?);
                xml.push_str(&format!("<param><value><string>{value}</string></value></param>"));
            }
            xml.push_str("</params></methodCall>");
            ("text/xml; charset=utf-8", xml.into_bytes())
        }
        Body::Graphql { query, variables } => {
            let mut vars = Config::new();
            for key in variables {
                let (out, field) = key.split_once('=').unwrap_or((key, key));
                vars.insert(out.into(), json!(required(config, field)?));
            }
            (
                "application/json",
                json!({"query":query,"variables":vars}).to_string().into_bytes(),
            )
        }
        Body::Soap {
            action,
            namespace,
            operation,
            fields,
        } => {
            insert(headers, "soapaction", &format!(r#""{action}""#))?;
            let operation = xml_name(operation)?;
            let namespace = xml_escape(namespace);
            let mut xml = format!(
                r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><m:{operation} xmlns:m="{namespace}">"#
            );
            for key in fields {
                let (out, field) = key.split_once('=').unwrap_or((key, key));
                let name = xml_name(out)?;
                let value = xml_escape(required(config, field)?);
                xml.push_str(&format!("<m:{name}>{value}</m:{name}>"));
            }
            xml.push_str(&format!("</m:{operation}></s:Body></s:Envelope>"));
            ("text/xml; charset=utf-8", xml.into_bytes())
        }
    };
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    Ok(bytes)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn xml_name(s: &str) -> Result<&str, ConnectorError> {
    if safe_segment(s)
        && s.as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
    {
        Ok(s)
    } else {
        Err(ConnectorError::Request)
    }
}

pub(crate) fn decode(bytes: &[u8], kind: &spec::ResponseType) -> Result<Data, ConnectorError> {
    if bytes.len() > MAX_BODY {
        return Err(ConnectorError::Budget);
    }
    Ok(match kind {
        spec::ResponseType::Json | spec::ResponseType::JsonArrayOrData => {
            let value: Value = serde_json::from_slice(bytes).map_err(|_| ConnectorError::Response)?;
            if matches!(kind, spec::ResponseType::JsonArrayOrData)
                && !value.is_array()
                && value.get("data").is_none()
            {
                return Err(ConnectorError::Response);
            }
            Data::Json(value)
        }
        spec::ResponseType::Text => Data::Json(json!(
            std::str::from_utf8(bytes).map_err(|_| ConnectorError::Response)?
        )),
        spec::ResponseType::Xml | spec::ResponseType::XmlRpc | spec::ResponseType::Soap => {
            let xml = std::str::from_utf8(bytes).map_err(|_| ConnectorError::Response)?;
            let doc = xml_doc(xml).ok_or(ConnectorError::Response)?;
            match kind {
                spec::ResponseType::XmlRpc => Data::Json(responses::xml_rpc(&doc)?),
                spec::ResponseType::Soap => {
                    responses::soap(&doc)?;
                    Data::Soap(xml.to_owned())
                }
                _ => Data::Xml(xml.to_owned()),
            }
        }
        spec::ResponseType::Prometheus => Data::Json(responses::prometheus(
            std::str::from_utf8(bytes).map_err(|_| ConnectorError::Response)?,
        )?),
        spec::ResponseType::Template => Data::Json(json!(
            std::str::from_utf8(bytes)
                .map_err(|_| ConnectorError::Response)?
                .trim()
        )),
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
    if let Some(pointer) = path.strip_prefix('#') {
        return value.pointer(pointer);
    }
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
    if !crate::within_xml_namespace_limit(xml) {
        return None;
    }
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
    let node = doc.root_element();
    let mut parts = xml_parts(path).peekable();
    if parts.peek() == Some(&node.tag_name().name()) {
        parts.next();
    }
    xml_extract(node, parts)
}

fn soap_at(xml: &str, path: &str) -> Option<String> {
    let doc = xml_doc(xml)?;
    let body = responses::soap(&doc).ok()?;
    let mut parts = xml_parts(path);
    let mut first = parts.next()?;
    if first == "Envelope" {
        first = parts.next()?;
    }
    if first != "Body" {
        return None;
    }
    let mut parts = parts.peekable();
    if parts.peek()?.starts_with('@') {
        return None;
    }
    xml_extract(body, parts)
}

fn xml_parts(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|s| !s.is_empty())
}

fn xml_extract<'p>(
    mut node: roxmltree::Node<'_, '_>,
    parts: impl Iterator<Item = &'p str>,
) -> Option<String> {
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
                .is_some_and(|v| {
                    if active.exists {
                        !v.is_null()
                    } else {
                        num(&v).is_some_and(|n| n > 0.0)
                    }
                })
        });
    active |= spec
        .active_metrics
        .iter()
        .any(|metric| metric_value(metric, &results).is_some_and(|v| v > 0.0));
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
        let Some(value) = extract(
            data,
            path,
            pair.reduce.as_ref(),
            &pair.filters,
            pair.sum_path.as_deref(),
        )
        .filter(|v| !v.is_null())
        .or_else(|| {
            extract(
                data,
                pair.fallback_path.as_deref()?,
                pair.reduce.as_ref(),
                &pair.filters,
                pair.sum_path.as_deref(),
            )
        })
        .or_else(|| pair.fallback.clone()) else {
            continue;
        };
        let eval = |metric: &Metric| metric_value(metric, &results);
        let denominator = pair.denominator.iter().filter_map(eval).sum::<f64>();
        let number = num(&value)
            .map(|v| v + pair.add.iter().filter_map(eval).sum::<f64>())
            .map(|v| {
                if !pair.denominator.is_empty() && !pair.fraction {
                    if denominator == 0.0 { 0.0 } else { v / denominator }
                } else {
                    v
                }
            })
            .map(|v| v * pair.factor.unwrap_or(1.0) + pair.offset.unwrap_or_default())
            .filter(|v| v.is_finite());
        active |= number.is_some_and(|v| v > 0.0) && spec.active_when.contains(&pair.id);
        let mut label = pair
            .label_field
            .as_ref()
            .and_then(|key| text(config.get(key)))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                pair.label_path
                    .as_deref()
                    .and_then(|p| scalar(data.get(p).as_ref()))
            })
            .unwrap_or_else(|| pair.label.clone());
        if let Some(metric) = &pair.label_count {
            label = label.replace("{}", &grouped(eval(metric).unwrap_or_default()));
        }
        let mut formatted = match (&pair.format, number) {
            (Format::RawText, _) => scalar(Some(&value)).unwrap_or_default(),
            (Format::Clock, _) => text(Some(&value))
                .and_then(|s| s.get(..19))
                .and_then(|s| {
                    time::PrimitiveDateTime::parse(
                        s,
                        &time::macros::format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]"),
                    )
                    .ok()
                })
                .map_or_else(|| "N/A".into(), |t| format!("{:02}:{:02}", t.hour(), t.minute())),
            (_, Some(v)) => format_number(&pair.format, v),
            (_, None) if value.as_str() == Some("N/A") => "N/A".into(),
            _ => continue,
        };
        if pair.fraction {
            formatted.push_str(&format!("/{}", grouped(denominator)));
        }
        if let Some(suffix) = &pair.suffix
            && formatted != "N/A"
        {
            formatted.push_str(suffix);
        }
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

fn metric_value(metric: &Metric, results: &BTreeMap<&str, Data>) -> Option<f64> {
    extract(
        results.get(metric.step.as_str())?,
        &metric.path,
        metric.reduce.as_ref(),
        &metric.filters,
        metric.sum_path.as_deref(),
    )
    .as_ref()
    .and_then(num)
}

fn extract(
    data: &Data,
    path: &str,
    reduce: Option<&Reduce>,
    filters: &[Filter],
    sum_path: Option<&str>,
) -> Option<Value> {
    let value = data.get(path)?;
    let Some(reduce) = reduce else { return Some(value) };
    let Some(array) = value.as_array() else {
        // Some API versions return a pre-reduced scalar instead of a list.
        return (matches!(reduce, Reduce::Sum) && sum_path.is_none() && filters.is_empty()).then_some(value);
    };
    let mut rows = array.iter().filter(|row| {
        filters.iter().all(|f| {
            let Some(found) = at(row, &f.path) else {
                return false;
            };
            let matches = equal(found, &f.value);
            match f.op {
                FilterOp::FilterEq => matches,
                FilterOp::FilterNe => !matches,
            }
        })
    });
    let field = sum_path.unwrap_or("");
    Some(match reduce {
        Reduce::Count => json!(rows.count()),
        Reduce::First => at(rows.next()?, field)?.clone(),
        Reduce::Average | Reduce::Sum | Reduce::FirstSnapshotSum => {
            let (sum, n) = rows
                .filter_map(|row| {
                    let row = if matches!(reduce, Reduce::FirstSnapshotSum) {
                        at(row, "Snapshots[0]")?
                    } else {
                        row
                    };
                    num(at(row, field)?)
                })
                .fold((0.0, 0), |(sum, n), v| (sum + v, n + 1));
            json!(if matches!(reduce, Reduce::Average) && n > 0 {
                sum / f64::from(n)
            } else {
                sum
            })
        }
    })
}

fn format_number(format: &Format, value: f64) -> String {
    match format {
        Format::Number | Format::RawText | Format::Clock => grouped(value),
        Format::GibDecimal => {
            let gb = value / 1_073_741_824.0;
            let number = format!("{gb:.2}");
            format!("{} GB", number.trim_end_matches('0').trim_end_matches('.'))
        }
        Format::Decimal => format!("{value:.1}"),
        Format::Uptime => {
            let seconds = value as u64;
            if seconds < 86400 {
                format_number(&Format::Duration, value)
            } else {
                format!(
                    "{}d {}:{:02}",
                    seconds / 86400,
                    seconds / 3600 % 24,
                    seconds / 60 % 60
                )
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_xml_namespace_declarations() {
        let declarations = (0..256)
            .map(|i| format!(" xmlns:p{i}='urn:{i}'"))
            .collect::<String>();
        assert!(xml_doc(&format!("<r{declarations}/>")).is_some());
        assert!(xml_doc(&format!("<r{declarations} xmlns:q='q'/>")).is_none());
    }

    #[test]
    fn structured_protocol_bodies_keep_field_values_as_data() {
        let field = "a<>&\"'}";
        let config = json!({"value":field}).as_object().cloned().unwrap();
        let base = Url::parse("https://example.test/").unwrap();
        let mut headers = HeaderMap::new();
        let mut encode = |body| {
            let bytes = request_body(&body, &base, &config, None, &mut headers).unwrap();
            String::from_utf8(bytes).unwrap()
        };
        let json = |body: &str| serde_json::from_str::<Value>(body).unwrap();
        let rpc = encode(Body::JsonRpc {
            method: "fixture.status".into(),
            params: Some("[true]".into()),
            fields: vec!["value".into()],
            legacy: false,
        });
        assert_eq!(
            json(&rpc),
            json!({"jsonrpc":"2.0","id":1,"method":"fixture.status","params":[true,field]})
        );

        let query = "query Status($filter: String!) { status(filter: $filter) }";
        let graphql = encode(Body::Graphql {
            query: query.into(),
            variables: vec!["filter=value".into()],
        });
        assert_eq!(
            json(&graphql),
            json!({"query":query,"variables":{"filter":field}})
        );

        let xml = encode(Body::XmlRpc {
            method: "fixture.status".into(),
            fields: vec!["value".into()],
        });
        assert_eq!(
            xml_at(&xml, "methodCall/params/param/value/string").as_deref(),
            Some(field)
        );

        let soap = encode(Body::Soap {
            action: "urn:fixture#Status".into(),
            namespace: "urn:fixture".into(),
            operation: "Status".into(),
            fields: vec!["Filter=value".into()],
        });
        assert_eq!(
            xml_at(&soap, "Envelope/Body/Status/Filter").as_deref(),
            Some(field)
        );
        assert_eq!(headers["soapaction"], r#""urn:fixture#Status""#);
    }
}
