//! Internal JSON dictionaries for the Heimdall Laravel `__()` / `trans()` contract.

use std::{collections::BTreeMap, fs, path::Path, sync::Arc};

use oxblade::translate::{MessageSelector, Number, Translator};
use serde_json::Value;

use crate::Result;

type Groups = BTreeMap<String, Value>;

/// A shareable translation catalog; selecting a request locale does not mutate it.
///
/// ```
/// use oxblade::translate::Translator;
/// let catalog = oxdall::i18n::Catalog::embedded()?;
/// assert_eq!(catalog.for_request("de-DE,de;q=0.9").locale(), "de");
/// assert_ne!(catalog.get("app.dashboard", &[], None), "app.dashboard");
/// # Ok::<(), oxdall::OxdallError>(())
/// ```
#[derive(Clone)]
pub struct Catalog {
    data: Arc<BTreeMap<String, Groups>>,
    locale: String,
}

macro_rules! dictionaries {
    ($($tag:literal),+ $(,)?) => {
        [$(($tag, include_str!(concat!("lang/", $tag, ".json")))),+]
    };
}

const EMBEDDED: [(&str, &str); 27] = dictionaries!(
    "az", "br", "cs", "da", "de", "el", "en", "es", "fi", "fr", "hu", "it", "jp", "ko", "lmo", "nl", "no",
    "pl", "pt", "rs", "ru", "sl", "sv", "tr", "uk", "zh", "zh_TW",
);

impl Catalog {
    /// Loads the pinned Heimdall dictionaries shipped with the binary.
    pub fn embedded() -> Result<Self> {
        let data = EMBEDDED
            .iter()
            .map(|(locale, raw)| Ok(((*locale).into(), serde_json::from_str(raw)?)))
            .collect::<Result<_>>()?;
        Ok(Self {
            data: Arc::new(data),
            locale: "en".into(),
        })
    }

    /// Loads translation groups from files such as `en/app.json`.
    /// Directory entries that are symlinks are not loaded.
    pub fn load(root: impl AsRef<Path>) -> Result<Self> {
        let mut data = BTreeMap::new();
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Ok(locale) = entry.file_name().into_string() else {
                continue;
            };
            let mut groups = BTreeMap::new();
            for entry in fs::read_dir(entry.path())? {
                let entry = entry?;
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "json")
                    && entry.file_type()?.is_file()
                    && let Some(group) = path.file_stem().and_then(|name| name.to_str())
                {
                    groups.insert(group.into(), serde_json::from_reader(fs::File::open(path)?)?);
                }
            }
            data.insert(locale, groups);
        }
        Ok(Self {
            data: Arc::new(data),
            locale: "en".into(),
        })
    }

    /// Locale selected for this catalog view.
    pub fn locale(&self) -> &str {
        &self.locale
    }

    /// Returns a catalog view for an HTTP Accept-Language header.
    /// Supports quality weights, regional fallback, and common aliases for
    /// Heimdall's `jp`, `rs`, and `zh_TW` locale spellings.
    pub fn for_request(&self, accept_language: &str) -> Self {
        let mut best = ("en", 0.0);
        for part in accept_language.split(',').take(64) {
            let (tag, quality) = match part.trim().split_once(';') {
                None => (part.trim(), 1.0),
                Some((tag, attrs)) => {
                    let Some(q) = attrs
                        .trim()
                        .strip_prefix("q=")
                        .and_then(|q| q.parse::<f32>().ok())
                    else {
                        continue;
                    };
                    (tag.trim(), q)
                }
            };
            if quality > best.1
                && quality <= 1.0
                && let Some(locale) = self.resolve(tag)
            {
                best = (locale, quality);
            }
        }
        Self {
            data: Arc::clone(&self.data),
            locale: best.0.into(),
        }
    }

    pub(crate) fn resolve(&self, requested: &str) -> Option<&str> {
        if requested.len() > 64 {
            return None;
        }
        let normalized = requested.replace('_', "-").to_ascii_lowercase();
        let base = normalized.split('-').next()?;
        let aliases: &[&str] = match base {
            "ja" => &["jp"],
            "sr" => &["rs"],
            "zh" if normalized == "zh-tw" || normalized.starts_with("zh-hant") => &["zh_TW", "zh"],
            _ => &[],
        };
        self.data
            .keys()
            .find(|tag| tag.replace('_', "-").eq_ignore_ascii_case(&normalized))
            .or_else(|| {
                aliases
                    .iter()
                    .find_map(|tag| self.data.get_key_value(*tag).map(|(tag, _)| tag))
            })
            .or_else(|| self.data.get_key_value(base).map(|(tag, _)| tag))
            .map(String::as_str)
    }

    fn lookup<'a>(&'a self, key: &str, locale: &str) -> Option<&'a str> {
        let (group, key_path) = key.split_once('.')?;
        let find = |locale: &str| {
            let group = self.data.get(locale)?.get(group)?;
            if let Some(line) = group.get(key_path).and_then(Value::as_str) {
                return Some(line);
            }
            key_path
                .split('.')
                .try_fold(group, |value, segment| value.get(segment))?
                .as_str()
        };
        find(locale).or_else(|| find("en"))
    }
}

impl Translator for Catalog {
    fn has(&self, key: &str, locale: Option<&str>) -> bool {
        let locale = locale.map_or(self.locale(), |tag| self.resolve(tag).unwrap_or("en"));
        self.lookup(key, locale).is_some()
    }

    fn get(&self, key: &str, replace: &[(&str, &str)], locale: Option<&str>) -> String {
        let locale = locale.map_or(self.locale(), |tag| self.resolve(tag).unwrap_or("en"));
        substitute(self.lookup(key, locale).unwrap_or(key), replace)
    }

    fn choice(&self, key: &str, number: Number, replace: &[(&str, &str)], locale: Option<&str>) -> String {
        let locale = locale.map_or(self.locale(), |tag| self.resolve(tag).unwrap_or("en"));
        let line = MessageSelector.choose(self.lookup(key, locale).unwrap_or(key), number, locale);
        if replace.iter().any(|(name, _)| *name == "count") {
            substitute(&line, replace)
        } else {
            let count = match number {
                Number::Int(n) => n.to_string(),
                Number::Float(n) => n.to_string(),
            };
            let replace: Vec<_> = replace
                .iter()
                .copied()
                .chain([("count", count.as_str())])
                .collect();
            substitute(&line, &replace)
        }
    }
}

fn substitute(line: &str, replace: &[(&str, &str)]) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some((before, after)) = rest.split_once(':') {
        out.push_str(before);
        let end = after
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(after.len());
        let (token, tail) = after.split_at(end);
        if let Some((_, value)) = replace.iter().find(|(name, _)| *name == token) {
            out.push_str(value);
        } else {
            out.push(':');
            out.push_str(token);
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_locales_negotiate_replace_and_fall_back() {
        let catalog = Catalog::embedded().unwrap();
        assert_eq!(catalog.data.len(), 27);
        assert_eq!(catalog.data.values().map(BTreeMap::len).sum::<usize>(), 107);
        assert_eq!(catalog.for_request("zh-Hant;q=0.9,en;q=0.7").locale(), "zh_TW");
        assert_eq!(catalog.for_request("ja-JP").locale(), "jp");
        assert_eq!(catalog.for_request("xx;q=0.9,de-DE;q=0.8,fr;q=0").locale(), "de");
        let root = tempfile::tempdir().unwrap();
        for locale in ["en", "nl"] {
            fs::create_dir(root.path().join(locale)).unwrap();
        }
        fs::write(
            root.path().join("en/app.json"),
            r#"{"nested":{"welcome":"Welcome :name and :nametag"}}"#,
        )
        .unwrap();
        fs::write(root.path().join("nl/app.json"), r#"{"dashboard":"Start"}"#).unwrap();
        let catalog = Catalog::load(root.path()).unwrap().for_request("nl-BE");
        assert_eq!(catalog.get("app.dashboard", &[], None), "Start");
        assert_eq!(
            catalog.get("app.nested.welcome", &[("name", "Ada")], None),
            "Welcome Ada and :nametag"
        );
        assert_eq!(catalog.get("app.missing", &[], None), "app.missing");
    }
}
