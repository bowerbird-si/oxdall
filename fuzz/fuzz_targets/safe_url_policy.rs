#![no_main]

use libfuzzer_sys::fuzz_target;
use oxdall::parsers::{is_allowed_http_url, validate_connector_destination};

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let _ = is_allowed_http_url(&text);
    let _ = validate_connector_destination(&text, None);
    let _ = validate_connector_destination(&text, Some(32400));
});
