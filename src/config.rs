use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

const DEFAULT_SEARCH: &str = "https://duckduckgo.com/?q={}";

#[derive(Debug, PartialEq)]
pub struct Search {
    /// Templates with exactly one `{}`, validated by `parse`.
    pub default: String,
    pub engines: BTreeMap<String, String>,
}

impl Default for Search {
    fn default() -> Self {
        Search {
            default: DEFAULT_SEARCH.to_string(),
            engines: BTreeMap::new(),
        }
    }
}

// Values are kept as JSON so one wrongly typed entry is dropped on its own
// instead of failing the whole file.
#[derive(Deserialize, Default)]
#[serde(default)]
struct RawConfig {
    search: RawSearch,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawSearch {
    default: Option<Value>,
    engines: BTreeMap<String, Value>,
}

fn check_template(value: &Value) -> Result<String, &'static str> {
    let template = value.as_str().ok_or("not a string")?;
    if template.matches("{}").count() != 1 {
        return Err("must contain exactly one {}");
    }
    let lower = template.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .ok_or("must start with http:// or https://")?;
    if rest.starts_with(['/', '?', '#', '{']) {
        return Err("has no host");
    }
    Ok(template.to_string())
}

/// An invalid file is an error; invalid entries in a valid file are dropped
/// with a warning.
fn parse(text: &str) -> Result<(Search, Vec<String>), serde_json::Error> {
    let raw: RawConfig = serde_json::from_str(text)?;
    let mut warnings = Vec::new();
    let mut search = Search::default();
    if let Some(value) = raw.search.default {
        match check_template(&value) {
            Ok(t) => search.default = t,
            Err(e) => warnings.push(format!(
                "search.default {value}: {e}, using {DEFAULT_SEARCH}"
            )),
        }
    }
    for (key, value) in raw.search.engines {
        if key.is_empty() || key.contains(char::is_whitespace) {
            warnings.push(format!(
                "search.engines {key:?}: key must be one word, dropped"
            ));
            continue;
        }
        match check_template(&value) {
            Ok(t) => {
                search.engines.insert(key, t);
            }
            Err(e) => warnings.push(format!("search.engines.{key} {value}: {e}, dropped")),
        }
    }
    Ok((search, warnings))
}

/// A missing file means defaults; a broken one is reported and also means defaults.
pub fn load(path: &Path) -> Search {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Search::default(),
        Err(e) => {
            eprintln!("quill: cannot read {}: {e}, using defaults", path.display());
            return Search::default();
        }
    };
    match parse(&text) {
        Ok((search, warnings)) => {
            for w in warnings {
                eprintln!("quill: {}: {w}", path.display());
            }
            search
        }
        Err(e) => {
            eprintln!("quill: invalid {}: {e}, using defaults", path.display());
            Search::default()
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const EXAMPLE: &str = r#"{
  "search": {
    "default": "https://duckduckgo.com/?q={}",
    "engines": {
      "g": "https://www.google.com/search?q={}",
      "gh": "https://github.com/search?q={}&type=code",
      "w": "https://en.wikipedia.org/w/index.php?search={}"
    }
  }
}"#;

    pub fn example() -> Search {
        parse(EXAMPLE).unwrap().0
    }

    #[test]
    fn example_and_empty_configs() {
        let (search, warnings) = parse(EXAMPLE).unwrap();
        assert!(warnings.is_empty());
        assert_eq!(search.engines.len(), 3);
        assert_eq!(parse("{}").unwrap().0, Search::default());
        assert_eq!(parse(r#"{"search":{}}"#).unwrap().0, Search::default());
        assert!(parse("{not json").is_err());
    }

    #[test]
    fn bad_templates_are_dropped() {
        let (search, warnings) = parse(
            r#"{"search": {
                "default": "javascript:{}",
                "engines": {
                    "ok": "https://example.com/?q={}",
                    "none": "https://example.com/",
                    "two": "https://example.com/{}?q={}",
                    "bare": "{}",
                    "nohost": "https:///?q={}",
                    "file": "file:///tmp/{}",
                    "num": 3,
                    "two words": "https://example.com/?q={}"
                }
            }}"#,
        )
        .unwrap();
        assert_eq!(search.default, DEFAULT_SEARCH);
        assert_eq!(search.engines.keys().collect::<Vec<_>>(), ["ok"]);
        assert_eq!(warnings.len(), 8);
    }

    #[test]
    fn missing_and_broken_files() {
        let dir = std::env::temp_dir().join(format!("quill-config-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        assert_eq!(load(&path), Search::default());
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(load(&path), Search::default());
        std::fs::write(&path, EXAMPLE).unwrap();
        assert_eq!(load(&path), example());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
