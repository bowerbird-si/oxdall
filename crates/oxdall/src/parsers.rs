//! Bounded, panic-free parsers for untrusted input.
//!
//! These entrypoints back both HTTP request handling and the repository's
//! `fuzz/` targets so every parser of untrusted input is exercised directly.

use std::path::Path;

use crate::{
    apps::{policy, spec},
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
