#![no_main]

use libfuzzer_sys::fuzz_target;
use oxdall::parsers::{generate_geometric_svg, parse_connector_spec_toml};

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let _ = parse_connector_spec_toml(&text);
    let svg = generate_geometric_svg(&text, 1280, 720);
    assert!(svg.starts_with("<svg"));
    assert!(!svg.to_ascii_lowercase().contains("<script"));
});
