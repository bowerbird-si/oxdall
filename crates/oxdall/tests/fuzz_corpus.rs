//! Committed fuzz corpus replay tests.
#![allow(clippy::expect_used)]

use std::{fs, path::Path};

use oxdall::parsers::{
    check_destination_ip, extract_connector_response, extract_typed_connector_response,
    generate_geometric_svg, inspect_nginx_dir, is_allowed_http_url, parse_autocomplete_response,
    parse_connector_spec_toml, parse_htpasswd, sanitize_svg, validate_connector_destination,
    validate_import_json,
};

fn corpus_files(target: &str) -> Vec<(String, Vec<u8>)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/corpus")
        .join(target);
    let mut entries: Vec<_> = fs::read_dir(&dir)
        .unwrap_or_else(|err| panic!("missing corpus directory {}: {err}", dir.display()))
        .map(|e| e.expect("read corpus entry").path())
        .filter(|p| p.is_file())
        .collect();
    entries.sort();
    assert!(
        !entries.is_empty(),
        "corpus directory {} must contain committed seeds",
        dir.display()
    );
    entries
        .into_iter()
        .map(|p| {
            (
                p.file_name().expect("seed name").to_string_lossy().into_owned(),
                fs::read(&p).unwrap_or_else(|err| panic!("read {}: {err}", p.display())),
            )
        })
        .collect()
}

#[test]
fn replay_svg_sanitizer_corpus() {
    for (_, bytes) in corpus_files("svg_sanitizer") {
        if let Some(clean) = sanitize_svg(&bytes) {
            let lower = clean.to_ascii_lowercase();
            assert!(!lower.contains("<script"));
            assert!(!lower.contains("<foreignobject"));
            assert!(!lower.contains("javascript:"));
            assert!(!lower.contains("onload="));
            assert!(!lower.contains("onerror="));
            let second = sanitize_svg(clean.as_bytes()).expect("idempotent svg");
            assert_eq!(clean, second);
        }
    }
}

#[test]
fn replay_nginx_access_gate_corpus() {
    for (name, bytes) in corpus_files("nginx_access_gate") {
        let text = String::from_utf8_lossy(&bytes);
        let _ = parse_htpasswd(&text);
        let dir = tempfile::tempdir().expect("tempdir");
        let sites = dir.path().join("nginx").join("site-confs");
        fs::create_dir_all(&sites).expect("mkdir");
        fs::write(sites.join("default.conf"), text.as_bytes()).expect("write");
        let decision = inspect_nginx_dir(dir.path(), false);
        match name.as_str() {
            "allow_deny.conf" | "auth_request.conf" | "loopback_listen.conf" | "try_files_403.conf" => {
                assert!(
                    matches!(
                        decision,
                        Err(oxdall::OxdallError::UnmanagedNginxAccessControl { .. })
                    ),
                    "{name}"
                );
            }
            "stock.conf" => assert!(decision.is_ok()),
            _ => {}
        }
    }
}

#[test]
fn replay_safe_url_policy_corpus() {
    for (name, bytes) in corpus_files("safe_url_policy") {
        let text = String::from_utf8_lossy(&bytes);
        let _ = is_allowed_http_url(&text);
        let destination = validate_connector_destination(&text, None);
        if matches!(name.as_str(), "metadata_v4.txt" | "metadata_v6.txt") {
            let raw = destination.expect("IP literal is syntactically valid");
            let url = url::Url::parse(&raw).expect("parsed destination");
            let ip = url
                .host_str()
                .expect("host")
                .trim_matches(['[', ']'])
                .parse()
                .expect("IP");
            assert!(!check_destination_ip(ip, false), "{name}");
            assert!(!check_destination_ip(ip, true), "{name}");
        }
        let _ = validate_connector_destination(&text, Some(32400));
    }
}

#[test]
fn replay_json_import_corpus() {
    for (name, bytes) in corpus_files("json_import") {
        assert_eq!(validate_import_json(&bytes), name.starts_with("valid_"), "{name}");
    }
}

#[test]
fn replay_declarative_spec_corpus() {
    for (_, bytes) in corpus_files("declarative_spec") {
        let text = String::from_utf8_lossy(&bytes);
        let _ = parse_connector_spec_toml(&text);
        let svg = generate_geometric_svg(&text, 1280, 720);
        assert!(svg.starts_with("<svg"));
        assert!(!svg.to_ascii_lowercase().contains("<script"));
    }
}

#[test]
fn connector_and_autocomplete_use_live_extractors() {
    for (name, bytes) in corpus_files("connector_response") {
        assert_eq!(
            extract_connector_response(
                &bytes,
                name.ends_with(".xml"),
                if name.ends_with(".xml") {
                    "/root/item/@value"
                } else {
                    "item[0].value"
                }
            ),
            match name.as_str() {
                "valid.xml" => Some(serde_json::json!("3")),
                "valid.json" => Some(serde_json::json!(3)),
                _ => None,
            }
        );
    }
    for (name, bytes) in corpus_files("autocomplete_response") {
        let provider = if name.ends_with(".xml") { "google" } else { "bing" };
        let expected = if name.starts_with("valid.") {
            vec!["hello"]
        } else {
            vec![]
        };
        assert_eq!(parse_autocomplete_response(provider, &bytes), expected, "{name}");
    }
}

#[test]
fn replay_m4_connector_decoders() {
    use serde_json::json;

    for (name, bytes) in corpus_files("connector_responses") {
        let (kind, path, expected) = match name.as_str() {
            "prometheus.txt" => (
                "prometheus",
                "monitor_status[0].labels.monitor_name",
                Some(json!("test } \"name\"")),
            ),
            "prometheus_invalid.txt" => ("prometheus", "$", None),
            "xml_rpc.xml" => ("xml_rpc", "counts[0].up", Some(json!(7))),
            "xml_rpc_fault.xml" => ("xml_rpc", "$", None),
            "soap.xml" => ("soap", "/Envelope/Body/Status/Count", Some(json!("12"))),
            "soap_fault.xml" | "soap_dtd.xml" | "soap_duplicate_body.xml" => {
                ("soap", "/Envelope/Body/Status/Count", None)
            }
            "template.txt" => ("template", "$", Some(json!("<script>not executable</script>"))),
            "template_invalid.txt" => ("template", "$", None),
            _ => panic!("missing replay expectation for {name}"),
        };
        assert_eq!(
            extract_typed_connector_response(&bytes, kind, path),
            expected,
            "{name}"
        );
    }
}

#[test]
fn soap_extraction_starts_at_the_validated_body() {
    let xml = br#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" xmlns:x="urn:decoy">
        <s:Header><Status><Count>99</Count></Status></s:Header>
        <x:Body><Status><Count>88</Count></Status></x:Body>
        <s:Body><Status><Count>12</Count></Status></s:Body>
        </s:Envelope>"#;
    assert_eq!(
        extract_typed_connector_response(xml, "soap", "/Envelope/Body/Status/Count"),
        Some(serde_json::json!("12"))
    );
    assert_eq!(
        extract_typed_connector_response(xml, "soap", "/Envelope/Header/Status/Count"),
        None
    );
}

#[test]
fn import_limits_match_the_http_validator() {
    let item = serde_json::json!({"title":"tile","url":"https://example.test"});
    assert!(validate_import_json(
        &serde_json::to_vec(&vec![&item; 500]).expect("encode")
    ));
    assert!(!validate_import_json(
        &serde_json::to_vec(&vec![&item; 501]).expect("encode")
    ));
    let mut exact = serde_json::to_vec(&item).expect("encode");
    exact.resize(1024 * 1024, b' ');
    assert!(validate_import_json(&exact));
    exact.push(b' ');
    assert!(!validate_import_json(&exact));
}
