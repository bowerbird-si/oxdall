use roxmltree::Node;
use serde_json::{Map, Value, json};

use super::policy::ConnectorError;

pub(super) fn xml_rpc(doc: &roxmltree::Document<'_>) -> Result<Value, ConnectorError> {
    let root = doc.root_element();
    if !root.has_tag_name("methodResponse") || child(root, "fault").is_some() {
        return Err(ConnectorError::Response);
    }
    let params = child(root, "params").ok_or(ConnectorError::Response)?;
    let param = child(params, "param").ok_or(ConnectorError::Response)?;
    rpc_value(child(param, "value").ok_or(ConnectorError::Response)?, 0).ok_or(ConnectorError::Response)
}

fn child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children().find(|child| child.has_tag_name(name))
}

fn rpc_value(node: Node<'_, '_>, depth: usize) -> Option<Value> {
    if depth >= 32 {
        return None;
    }
    let Some(typed) = node.first_element_child() else {
        return Some(json!(node.text().unwrap_or_default()));
    };
    let text = typed.text().unwrap_or_default();
    Some(match typed.tag_name().name() {
        "int" | "i4" | "i8" => json!(text.parse::<i64>().ok()?),
        "boolean" => match text {
            "1" => json!(true),
            "0" => json!(false),
            _ => return None,
        },
        "double" => {
            let value = text.parse::<f64>().ok()?;
            json!(value.is_finite().then_some(value)?)
        }
        "string" | "dateTime.iso8601" | "base64" => json!(text),
        "nil" => Value::Null,
        "array" => child(typed, "data")?
            .children()
            .filter(Node::is_element)
            .map(|v| v.has_tag_name("value").then(|| rpc_value(v, depth + 1)).flatten())
            .collect::<Option<Vec<_>>>()?
            .into(),
        "struct" => {
            let mut fields = Map::new();
            for member in typed.children().filter(Node::is_element) {
                if !member.has_tag_name("member") {
                    return None;
                }
                let name = child(member, "name")?.text()?;
                let value = rpc_value(child(member, "value")?, depth + 1)?;
                if fields.insert(name.into(), value).is_some() {
                    return None;
                }
            }
            Value::Object(fields)
        }
        _ => return None,
    })
}

fn soap_namespace(ns: &str) -> bool {
    matches!(
        ns,
        "http://schemas.xmlsoap.org/soap/envelope/" | "http://www.w3.org/2003/05/soap-envelope"
    )
}

fn soap_element(node: Node<'_, '_>, name: &str) -> bool {
    node.has_tag_name(name) && node.tag_name().namespace().is_some_and(soap_namespace)
}

pub(super) fn soap<'a, 'input>(
    doc: &'a roxmltree::Document<'input>,
) -> Result<roxmltree::Node<'a, 'input>, ConnectorError> {
    let root = doc.root_element();
    let ns = root.tag_name().namespace().ok_or(ConnectorError::Response)?;
    if !soap_namespace(ns) || !root.has_tag_name("Envelope") {
        return Err(ConnectorError::Response);
    }
    let mut bodies = root.descendants().filter(|n| soap_element(*n, "Body"));
    let body = bodies.next().ok_or(ConnectorError::Response)?;
    if body.parent() != Some(root)
        || body.tag_name().namespace() != Some(ns)
        || bodies.next().is_some()
        || body.descendants().any(|n| soap_element(n, "Fault"))
    {
        return Err(ConnectorError::Response);
    }
    Ok(body)
}

pub(super) fn prometheus(input: &str) -> Result<Value, ConnectorError> {
    let mut metrics = Map::new();
    let mut types: std::collections::BTreeMap<&str, &str> = std::collections::BTreeMap::new();
    let mut samples = 0;
    let mut has_metadata = false;
    for line in input.lines().map(str::trim_ascii) {
        if let Some(comment) = line.strip_prefix('#') {
            let mut fields = comment.split_ascii_whitespace();
            if let Some(kind @ ("TYPE" | "HELP")) = fields.next() {
                let name = fields.next().ok_or(ConnectorError::Response)?;
                if name_len(name, true) != Some(name.len()) {
                    return Err(ConnectorError::Response);
                }
                if kind == "TYPE" {
                    let metric_type = fields.next().ok_or(ConnectorError::Response)?;
                    if !matches!(
                        metric_type,
                        "counter" | "gauge" | "histogram" | "summary" | "untyped"
                    ) || fields.next().is_some()
                    {
                        return Err(ConnectorError::Response);
                    }
                    if let Some(previous) = types.insert(name, metric_type)
                        && previous != metric_type
                    {
                        return Err(ConnectorError::Response);
                    }
                }
                has_metadata = true;
            }
            continue;
        }
        if line.is_empty() {
            continue;
        }
        if line.len() > 16 * 1024 || samples >= 32_768 {
            return Err(ConnectorError::Response);
        }
        let (name, labels, value) = sample(line).ok_or(ConnectorError::Response)?;
        let rows = metrics.entry(name).or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(rows) = rows {
            rows.push(json!({"value": value, "labels": labels}));
        }
        samples += 1;
    }
    if samples == 0 && !has_metadata {
        return Err(ConnectorError::Response);
    }
    Ok(Value::Object(metrics))
}

fn name_len(s: &str, metric: bool) -> Option<usize> {
    let first = |b: u8| b.is_ascii_alphabetic() || b == b'_' || (metric && b == b':');
    if !s.bytes().next().is_some_and(first) {
        return None;
    }
    let len = s.bytes().take_while(|b| first(*b) || b.is_ascii_digit()).count();
    (len <= 256).then_some(len)
}

fn sample(mut line: &str) -> Option<(&str, Map<String, Value>, Value)> {
    let (name, rest) = line.split_at(name_len(line, true)?);
    let mut labels = Map::new();
    line = rest;
    if let Some(rest) = line.strip_prefix('{') {
        line = rest.trim_ascii_start();
        while !line.starts_with('}') {
            if labels.len() >= 32 {
                return None;
            }
            let (key, tail) = line.split_at(name_len(line, false)?);
            let quoted = tail
                .trim_ascii_start()
                .strip_prefix('=')?
                .trim_ascii_start()
                .strip_prefix('"')?;
            let mut value = String::new();
            let mut escaped = false;
            let mut end = None;
            for (offset, ch) in quoted.char_indices() {
                if escaped {
                    value.push(match ch {
                        'n' => '\n',
                        '"' | '\\' => ch,
                        _ => return None,
                    });
                    escaped = false;
                } else if ch == '"' {
                    end = Some(offset + 1);
                    break;
                } else if ch == '\\' {
                    escaped = true;
                } else {
                    value.push(ch);
                }
            }
            if labels.insert(key.into(), json!(value)).is_some() {
                return None;
            }
            line = quoted.get(end?..)?.trim_ascii_start();
            if let Some(tail) = line.strip_prefix(',') {
                line = tail.trim_ascii_start();
            } else if !line.starts_with('}') {
                return None;
            }
        }
        line = line.strip_prefix('}')?;
    }
    if !line.starts_with([' ', '\t']) {
        return None;
    }
    let mut parts = line.split_ascii_whitespace();
    let raw = parts.next()?;
    let value = match raw {
        "NaN" | "+Inf" | "-Inf" => Value::Null,
        _ => {
            let num = raw.parse::<f64>().ok()?;
            if !num.is_finite() {
                return None;
            }
            json!(num)
        }
    };
    if parts.next().is_some_and(|ts| ts.parse::<i64>().is_err()) || parts.next().is_some() {
        return None;
    }
    Some((name, labels, value))
}
