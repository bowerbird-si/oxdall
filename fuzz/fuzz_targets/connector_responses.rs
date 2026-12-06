#![no_main]

use libfuzzer_sys::fuzz_target;
use oxdall::parsers::{extract_connector_response, extract_typed_connector_response, parse_autocomplete_response};

fuzz_target!(|data: &[u8]| {
    let _ = extract_connector_response(data, false, "count");
    let _ = extract_connector_response(data, false, "data.sessions");
    let _ = extract_connector_response(data, true, "MediaContainer.@size");
    for (kind, path) in [
        ("prometheus", "monitor_status[0].labels.monitor_name"),
        ("xml_rpc", "counts[0].up"),
        ("soap", "/Envelope/Body/Status/Count"),
        ("template", "$"),
    ] {
        let _ = extract_typed_connector_response(data, kind, path);
    }
    let _ = parse_autocomplete_response("google", data);
    let _ = parse_autocomplete_response("bing", data);
    let _ = parse_autocomplete_response("ddg", data);
});
