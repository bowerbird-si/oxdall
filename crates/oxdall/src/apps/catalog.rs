use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Deserialize, Serialize)]
pub(crate) struct Entry {
    pub appid: String,
    pub name: String,
    pub website: String,
    pub description: String,
    pub tile_background: String,
    pub enhanced: bool,
    pub icon: String,
    pub class: String,
}

#[derive(Default)]
pub(crate) struct Catalog(BTreeMap<String, Entry>);

impl Catalog {
    pub fn load() -> Result<Self, serde_json::Error> {
        let entries: Vec<Entry> = serde_json::from_str(include_str!("../../resources/catalog.json"))?;
        Ok(Self(
            entries.into_iter().map(|app| (app.appid.clone(), app)).collect(),
        ))
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.0.get(id)
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.0.values()
    }
}

pub(crate) fn monogram(id: &str, name: &str) -> Vec<u8> {
    let initials: String = deunicode::deunicode(name)
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(2)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let initials = if initials.is_empty() { "?" } else { &initials };
    let palette = ["#294f6d", "#55417a", "#2e6055", "#684952", "#695022", "#364774"];
    let shade = palette[usize::from(Sha256::digest(id)[0]) % palette.len()];
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64"><rect width="64" height="64" rx="12" fill="{shade}"/><text x="32" y="34" text-anchor="middle" dominant-baseline="middle" font-family="sans-serif" font-weight="bold" font-size="24" fill="white">{initials}</text></svg>"#).into_bytes()
}
