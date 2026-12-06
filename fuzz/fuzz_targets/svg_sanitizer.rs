#![no_main]

use libfuzzer_sys::fuzz_target;
use oxdall::parsers::sanitize_svg;

fuzz_target!(|data: &[u8]| {
    if let Some(clean) = sanitize_svg(data) {
        let lower = clean.to_ascii_lowercase();
        assert!(!lower.contains("<script"));
        assert!(!lower.contains("<foreignobject"));
        assert!(!lower.contains("javascript:"));
        assert!(!lower.contains("onload="));
        assert!(!lower.contains("onerror="));
        // Idempotency: sanitizing clean output must yield identical bytes.
        let second = sanitize_svg(clean.as_bytes()).expect("sanitized SVG must remain valid");
        assert_eq!(clean, second);
    }
});
