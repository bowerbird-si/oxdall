#![no_main]

use libfuzzer_sys::fuzz_target;
use oxdall::parsers::{extract_connector_response, parse_autocomplete_response};

fuzz_target!(|data: &[u8]| {
    let _ = extract_connector_response(data, false, "count");
    let _ = extract_connector_response(data, false, "data.sessions");
    let _ = extract_connector_response(data, true, "MediaContainer.@size");
    let _ = parse_autocomplete_response("google", data);
    let _ = parse_autocomplete_response("bing", data);
    let _ = parse_autocomplete_response("ddg", data);
});
