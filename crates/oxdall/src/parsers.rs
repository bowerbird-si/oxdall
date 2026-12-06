//! Bounded, panic-free parsers for untrusted input.
//!
//! These entrypoints back both HTTP request handling and the repository's
//! `fuzz/` targets so every parser of untrusted input is exercised directly.

use std::{net::IpAddr, path::Path};

use crate::{
    apps::{engine, policy, spec},
    media::{fetch, geometric_bg, svg_sanitizer},
    nginx_gate::{self, HtpasswdStore, NginxAccessPolicy},
};

/// Sanitizes untrusted SVG bytes with Oxdall's independent allowlist sanitizer.
///
/// Returns `Some(sanitized_svg)` on valid input or `None` when the input is
/// malformed, exceeds limits, or violates the SVG allowlist.
pub fn sanitize_svg(input: &[u8]) -> Option<String> {
    svg_sanitizer::sanitize_svg(input, &svg_sanitizer::SvgSanitizerConfig::default()).ok()
}

/// Generates a deterministic geometric SVG background from an arbitrary seed.
pub fn generate_geometric_svg(seed: &str, width: u32, height: u32) -> String {
    geometric_bg::generate_geometric_svg(seed, width, height)
}

/// Validates a connector destination URL with an optional default port.
pub fn validate_connector_destination(value: &str, default_port: Option<u16>) -> Option<String> {
    policy::destination(value, default_port).map(|u| u.into())
}

/// Returns whether a raw string is a syntactically allowed HTTP(S) URL without
/// embedded credentials.
pub fn is_allowed_http_url(raw: &str) -> bool {
    fetch::http_url(raw).is_some()
}

/// Validates a `HeimdallExport.json` import payload against Oxdall's schema,
/// size cap, and `http`/`https` URL constraints.
pub fn validate_import_json(bytes: &[u8]) -> bool {
    crate::web::exchange::validate_import_bytes(bytes)
}

/// Applies the connector address policy used for DNS results and each redirect.
///
/// ```
/// use oxdall::parsers::check_destination_ip;
/// assert!(!check_destination_ip(std::net::Ipv4Addr::LOCALHOST.into(), false));
/// ```
pub fn check_destination_ip(ip: IpAddr, allow_internal: bool) -> bool {
    policy::permitted(ip, allow_internal)
}

/// Extracts a connector response field using the same JSON or XML paths as live polls.
/// Returns `None` if decoding fails or the path does not exist.
///
/// ```
/// use oxdall::parsers::extract_connector_response;
/// assert_eq!(
///     extract_connector_response(br#"{"count":3}"#, false, "count"),
///     Some(serde_json::json!(3)),
/// );
/// ```
pub fn extract_connector_response(bytes: &[u8], xml: bool, path: &str) -> Option<serde_json::Value> {
    let kind = if xml {
        spec::ResponseType::Xml
    } else {
        spec::ResponseType::Json
    };
    engine::decode(bytes, &kind).ok()?.get(path)
}

/// Extracts a typed connector field using the same decoders as live polls.
///
/// Returns `None` if the response kind, body, or path is invalid.
///
/// ```
/// use oxdall::parsers::extract_typed_connector_response;
/// assert_eq!(
///     extract_typed_connector_response(b"jobs{state=\"active\"} 3\n", "prometheus", "jobs[0].value"),
///     Some(serde_json::json!(3.0)),
/// );
/// ```
pub fn extract_typed_connector_response(bytes: &[u8], kind: &str, path: &str) -> Option<serde_json::Value> {
    let kind = match kind {
        "json" => spec::ResponseType::Json,
        "xml" => spec::ResponseType::Xml,
        "xml_rpc" => spec::ResponseType::XmlRpc,
        "soap" => spec::ResponseType::Soap,
        "text" => spec::ResponseType::Text,
        "template" => spec::ResponseType::Template,
        "prometheus" => spec::ResponseType::Prometheus,
        _ => return None,
    };
    engine::decode(bytes, &kind).ok()?.get(path)
}

/// Parses Heimdall autocomplete suggestions, using XML for Google and JSON otherwise.
///
/// ```
/// use oxdall::parsers::parse_autocomplete_response;
/// assert_eq!(parse_autocomplete_response("bing", br#"["term",["one"]]"#), ["one"]);
/// ```
pub fn parse_autocomplete_response(provider: &str, bytes: &[u8]) -> Vec<String> {
    crate::search::parse_suggestions(provider, bytes)
}

/// Parses an `.htpasswd` file without panicking.
pub fn parse_htpasswd(contents: &str) -> bool {
    HtpasswdStore::parse(contents, Path::new(".htpasswd")).is_ok()
}

/// Inspects a directory containing LinuxServer nginx configuration.
pub fn inspect_nginx_dir(
    config_dir: impl AsRef<Path>,
    allow_unmanaged: bool,
) -> crate::Result<NginxAccessPolicy> {
    nginx_gate::inspect(config_dir, allow_unmanaged)
}

/// Parses a declarative connector TOML specification.
pub fn parse_connector_spec_toml(source: &str) -> bool {
    spec::parse_spec_toml(source)
}
