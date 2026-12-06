#![no_main]

use libfuzzer_sys::fuzz_target;
use oxdall::parsers::{check_destination_ip, is_allowed_http_url, validate_connector_destination};

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let _ = is_allowed_http_url(&text);
    if let Some(url) = validate_connector_destination(&text, None)
        && let Ok(url) = url::Url::parse(&url)
        && let Some(ip) = url
            .host_str()
            .and_then(|host| host.trim_matches(['[', ']']).parse().ok())
    {
        let _ = check_destination_ip(ip, false);
        let _ = check_destination_ip(ip, true);
    }
    let _ = validate_connector_destination(&text, Some(32400));
});
