use std::{collections::BTreeMap, io::Read, path::Path};

use serde::Deserialize;
use url::Url;

use crate::{data::Item, media::fetch::http_url};

#[derive(Deserialize)]
pub(crate) struct Provider {
    pub name: String,
    url: Option<String>,
    query: Option<String>,
    autocomplete: Option<String>,
}

pub(crate) type Providers = BTreeMap<String, Provider>;

pub(crate) fn load(www: &Path) -> Providers {
    let path = www.join("searchproviders.yaml");
    if let Ok(file) = std::fs::File::open(path) {
        let mut bytes = Vec::new();
        if file.take(65_537).read_to_end(&mut bytes).is_ok()
            && bytes.len() <= 65_536
            && let Ok(parsed) = serde_yaml::from_slice(&bytes)
        {
            return parsed;
        }
    }
    serde_yaml::from_str(include_str!("../resources/searchproviders.yaml")).unwrap_or_default()
}

impl Provider {
    pub fn destination(&self, query: &str) -> Option<Url> {
        let mut url = http_url(self.url.as_deref()?)?;
        if !query.trim().is_empty() {
            url.query_pairs_mut().append_pair(self.query.as_deref()?, query);
        }
        Some(url)
    }

    pub fn suggestions_url(&self, query: &str) -> Option<String> {
        Some(self.autocomplete.as_ref()?.replace("{query}", &encode(query)))
    }
}

fn encode(query: &str) -> String {
    url::form_urlencoded::byte_serialize(query.as_bytes()).collect()
}

#[derive(Clone, Copy)]
pub(crate) enum Foundation {
    Whoogle,
    Searx,
    Jackett,
    NzbHydra,
}

impl Foundation {
    pub fn for_name(name: &str) -> Option<Self> {
        match name.rsplit('\\').next()?.to_ascii_lowercase().as_str() {
            "whoogle" => Some(Self::Whoogle),
            "searx" => Some(Self::Searx),
            "jackett" => Some(Self::Jackett),
            "nzbhydra" | "nzbhydra2" => Some(Self::NzbHydra),
            _ => None,
        }
    }

    pub fn for_item(item: &Item, catalog_name: Option<&str>) -> Option<Self> {
        item.class
            .as_deref()
            .and_then(Self::for_name)
            .or_else(|| catalog_name.and_then(Self::for_name))
    }

    pub fn destination(self, base: &str, query: &str) -> Option<Url> {
        let mut url = http_url(base)?;
        if query.trim().is_empty() {
            return Some(url);
        }
        url.set_query(None);
        url.set_fragment(None);
        let mut segments = url.path_segments_mut().ok()?;
        segments.pop_if_empty();
        match self {
            Self::Whoogle | Self::Searx => {
                segments.push("search");
            }
            Self::Jackett => {
                segments.extend(["UI", "Dashboard"]);
            }
            Self::NzbHydra => {
                segments.push("");
            }
        }
        drop(segments);
        match self {
            Self::Whoogle | Self::Searx => {
                url.query_pairs_mut().append_pair("q", query);
            }
            Self::Jackett => url.set_fragment(Some(&format!("search={}", encode(query).replace('+', "%20")))),
            Self::NzbHydra => {
                url.query_pairs_mut()
                    .append_pair("category", "All")
                    .append_pair("query", query)
                    .append_pair("mode", "search");
            }
        }
        Some(url)
    }
}

pub(crate) const MAX_AUTOCOMPLETE_BODY: usize = 128 * 1024;

pub(crate) fn parse_suggestions(provider: &str, bytes: &[u8]) -> Vec<String> {
    if bytes.len() > MAX_AUTOCOMPLETE_BODY {
        return Vec::new();
    }
    if provider == "google" {
        return std::str::from_utf8(bytes)
            .ok()
            .filter(|s| crate::within_xml_namespace_limit(s))
            .and_then(|s| roxmltree::Document::parse(s).ok())
            .map(|doc| {
                doc.descendants()
                    .filter(|n| n.has_tag_name("suggestion"))
                    .filter_map(|n| n.attribute("data"))
                    .take(25)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
    }
    let Ok(data) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return Vec::new();
    };
    let Some(entries) = data
        .get(1)
        .and_then(serde_json::Value::as_array)
        .or_else(|| data.as_array())
    else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|v| v.as_str().or_else(|| v.get("phrase")?.as_str()))
        .take(25)
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_xml_namespace_declarations() {
        let declarations = (0..256)
            .map(|i| format!(" xmlns:p{i}='urn:{i}'"))
            .collect::<String>();
        let suggestions = |extra: &str| {
            parse_suggestions(
                "google",
                format!("<r{declarations}{extra}><suggestion data='one'/></r>").as_bytes(),
            )
        };
        assert_eq!(suggestions(""), ["one"]);
        assert!(suggestions(" xmlns:q='q'").is_empty());
    }

    #[test]
    fn autocomplete_provider_formats() {
        let xml = br#"<?xml version="1.0"?><toplevel><CompleteSuggestion><suggestion data="A &amp; B"/></CompleteSuggestion></toplevel>"#;
        assert_eq!(parse_suggestions("google", xml), ["A & B"]);
        assert_eq!(
            parse_suggestions("bing", br#"["term",["one","two"]]"#),
            ["one", "two"]
        );
        assert_eq!(
            parse_suggestions("ddg", br#"[{"phrase":"one"},{"phrase":"two"}]"#),
            ["one", "two"]
        );
        assert!(
            parse_suggestions(
                "google",
                br#"<!DOCTYPE x [<!ENTITY x "x">]><suggestion data="&x;"/>"#
            )
            .is_empty()
        );
    }
}
