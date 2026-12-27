use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const DEFAULT_SEARCH: &str = "https://duckduckgo.com/?q={}";

#[derive(Debug, PartialEq, Serialize)]
pub struct Search {
    /// Templates with exactly one `{}`, validated by `validate`.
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

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Config {
    pub search: Search,
    pub video: Video,
    pub passkeys: Passkeys,
    pub security_keys: SecurityKeys,
}

/// Passkeys on a phone, for web pages.
#[derive(Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Passkeys {
    pub enabled: bool,
}

/// Security keys for web pages; does something on Linux only.
#[derive(Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct SecurityKeys {
    pub enabled: bool,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Video {
    pub auto_pip: bool,
}

impl Default for Video {
    fn default() -> Self {
        Self { auto_pip: true }
    }
}

// Values are kept untyped so one wrongly typed entry is dropped on its own
// instead of failing the whole file.
#[derive(Deserialize, Default)]
#[serde(default)]
struct RawConfig {
    search: RawSearch,
    video: Video,
    passkeys: Passkeys,
    security_keys: SecurityKeys,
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

fn validate(raw: RawSearch) -> (Search, Vec<String>) {
    let mut warnings = Vec::new();
    let mut search = Search::default();
    if let Some(value) = raw.default {
        match check_template(&value) {
            Ok(t) => search.default = t,
            Err(e) => warnings.push(format!(
                "search.default {value}: {e}, using {DEFAULT_SEARCH}"
            )),
        }
    }
    for (key, value) in raw.engines {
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
    (search, warnings)
}

const TEMPLATE: &str = include_str!("../config.toml");

pub fn reload(path: &Path) -> io::Result<Config> {
    parse_file(path, true)
}

fn read(path: &Path) -> io::Result<Config> {
    parse_file(path, false)
}

fn parse_file(path: &Path, strict: bool) -> io::Result<Config> {
    let text = fs::read_to_string(path)?;
    let raw: RawConfig = if path.extension().is_some_and(|ext| ext == "json") {
        serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
    } else {
        toml::from_str(&text).map_err(io::Error::other)?
    };
    let (search, warnings) = validate(raw.search);
    if strict && !warnings.is_empty() {
        return Err(io::Error::other(warnings.join(", ")));
    }
    for warning in warnings {
        eprintln!("quill: {}: {warning}", path.display());
    }
    Ok(Config {
        search,
        video: raw.video,
        passkeys: raw.passkeys,
        security_keys: raw.security_keys,
    })
}

fn create(path: &Path) -> io::Result<Config> {
    let legacy = path.with_extension("json");
    let (config, text) = match read(&legacy) {
        Ok(config) => {
            let text = toml::to_string_pretty(&config).map_err(io::Error::other)?;
            (config, text)
        }
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidData
            ) =>
        {
            if e.kind() == io::ErrorKind::InvalidData {
                eprintln!("quill: invalid {}: {e}, using defaults", legacy.display());
            }
            (Config::default(), TEMPLATE.into())
        }
        Err(e) => return Err(io::Error::other(format!("{}: {e}", legacy.display()))),
    };
    fs::File::create_new(path)?.write_all(text.as_bytes())?;
    Ok(config)
}

pub fn load(path: &Path) -> Config {
    read(path)
        .or_else(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                create(path)
            } else {
                Err(e)
            }
        })
        .unwrap_or_else(|e| {
            eprintln!("quill: {}: {e}, using defaults", path.display());
            Config::default()
        })
}

pub fn edit(path: &Path) -> io::Result<()> {
    if !path.try_exists()? {
        create(path)?;
    }
    #[cfg(target_os = "macos")]
    {
        if !std::process::Command::new("/usr/bin/open")
            .arg("-t")
            .arg(path)
            .status()?
            .success()
        {
            return Err(io::Error::other("text editor failed to open"));
        }
    }
    #[cfg(target_os = "linux")]
    {
        use gio::prelude::*;
        let editor = gio::AppInfo::default_for_type("text/plain", false)
            .ok_or_else(|| io::Error::other("no default text editor"))?;
        editor
            .launch(&[gio::File::for_path(path)], None::<&gio::AppLaunchContext>)
            .map_err(io::Error::other)?;
    }
    Ok(())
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

    fn parse(text: &str) -> Result<(Search, Vec<String>), serde_json::Error> {
        serde_json::from_str::<RawConfig>(text).map(|raw| validate(raw.search))
    }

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
    fn template_and_user_edits_survive_restart() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let path = dir.join("config.toml");
        assert_eq!(load(&path), Config::default());
        assert_eq!(fs::read_to_string(&path).unwrap(), TEMPLATE);
        assert_eq!(read(&path).unwrap(), Config::default());
        fs::write(&path, TEMPLATE.replace("# gh =", "gh =")).unwrap();
        assert_eq!(load(&path).search.engines["gh"], example().engines["gh"]);
        fs::write(&path, TEMPLATE.replace("# gh =", "bad = 12\ngh =")).unwrap();
        assert_eq!(load(&path).search.engines.len(), 1);
        assert!(reload(&path).is_err());
        fs::write(&path, "[video]\nauto_pip = false").unwrap();
        assert!(!reload(&path).unwrap().video.auto_pip);
        assert!(!reload(&path).unwrap().security_keys.enabled);
        fs::write(&path, "[security_keys]\nenabled = true").unwrap();
        assert!(reload(&path).unwrap().security_keys.enabled);
        assert!(!reload(&path).unwrap().passkeys.enabled);
        fs::write(&path, "[passkeys]\nenabled = true").unwrap();
        assert!(reload(&path).unwrap().passkeys.enabled);
        fs::write(&path, "[search]").unwrap();
        assert!(load(&path).video.auto_pip);
        fs::write(&path, "[broken").unwrap();
        assert!(reload(&path).is_err());
        assert_eq!(load(&path), Config::default());
        assert_eq!(fs::read_to_string(&path).unwrap(), "[broken");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn imports_json_once_without_overwriting_either_file() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let path = dir.join("config.toml");
        let old = dir.join("config.json");
        fs::write(&old, "{broken").unwrap();
        assert_eq!(load(&path), Config::default());
        assert_eq!(fs::read_to_string(&old).unwrap(), "{broken");
        assert_eq!(fs::read_to_string(&path).unwrap(), TEMPLATE);
        fs::remove_file(&path).unwrap();
        fs::write(&old, EXAMPLE).unwrap();
        assert_eq!(load(&path).search, example());
        assert_eq!(read(&path).unwrap().search, example());
        assert_eq!(fs::read_to_string(&old).unwrap(), EXAMPLE);
        fs::write(&path, TEMPLATE).unwrap();
        assert_eq!(load(&path), Config::default());
        fs::remove_dir_all(dir).unwrap();
    }
}
