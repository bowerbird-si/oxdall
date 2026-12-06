#![no_main]

use libfuzzer_sys::fuzz_target;
use oxdall::parsers::{inspect_nginx_dir, parse_htpasswd};

fuzz_target!(|data: &[u8]| {
    if data.len() > 64 * 1024 {
        return;
    }
    let text = String::from_utf8_lossy(data);
    let _ = parse_htpasswd(&text);
    if let Ok(dir) = tempfile::tempdir() {
        let site_dir = dir.path().join("nginx").join("site-confs");
        if std::fs::create_dir_all(&site_dir).is_ok() {
            let _ = std::fs::write(site_dir.join("default.conf"), text.as_bytes());
            let _ = inspect_nginx_dir(dir.path(), false);
        }
    }
});
