//! Validate Oxdall policy decisions against the synthetic nginx cases.

use std::fs;

use oxdall::{
    OxdallError,
    nginx_gate::{NginxAccessPolicy, inspect},
};

#[test]
fn nginx_synthetic_cases() {
    let cases: serde_json::Value = serde_json::from_str(include_str!("fixtures/nginx.json")).unwrap();
    for case in cases["cases"].as_array().unwrap() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("nginx/site-confs");
        if let Some(site) = case["site"].as_str() {
            fs::create_dir_all(&sites).unwrap();
            fs::write(sites.join("default.conf"), site).unwrap();
        }
        if let Some(passwords) = case["htpasswd"].as_str() {
            fs::write(root.path().join("nginx/.htpasswd"), passwords).unwrap();
        }
        let actual = match inspect(root.path(), false) {
            Ok(NginxAccessPolicy::Open) => "open",
            Ok(NginxAccessPolicy::BasicAuth(_)) => "basic",
            Ok(_) => panic!("unexpected nginx policy"),
            Err(OxdallError::UnmanagedNginxAccessControl { .. }) => "unmanaged",
            Err(error) => panic!("unexpected failure: {error}"),
        };
        assert_eq!(actual, case["policy"].as_str().unwrap(), "{}", case["id"]);
    }
}
