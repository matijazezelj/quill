//! Content blocking: which block lists to load and which sites are exempt.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Prefix of quill's identifiers in WebKit's rule-list store; other lists there are left alone.
pub const ID_PREFIX: &str = "quill-";

/// The block lists to load, as (identifier, file): the data folder's, installed by
/// scripts/fetch-blocklists.sh, when it has any, else the ones shipped with the app.
pub fn lists(data_dir: &Path) -> Vec<(String, PathBuf)> {
    #[cfg(target_os = "linux")]
    let resources = "share/quill/blocklists";
    #[cfg(target_os = "macos")]
    let resources = "Resources/blocklists";
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join(resources)));
    let lists = std::iter::once(data_dir.join("blocklists"))
        .chain(bundled)
        .map(|dir| lists_in(&dir))
        .find(|lists| !lists.is_empty())
        .unwrap_or_default();
    if lists.is_empty() {
        eprintln!(
            "quill: no block lists, so content blocking is off; scripts/fetch-blocklists.sh installs them"
        );
    }
    lists
}

/// The identifier changes with the file, so WebKit compiles a list again only then.
fn lists_in(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut lists: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension()? != "json" {
                return None;
            }
            let stem = path.file_stem()?.to_str()?.to_string();
            let meta = entry.metadata().ok()?;
            let modified = meta
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?;
            let id = format!("{ID_PREFIX}{stem}-{}-{}", meta.len(), modified.as_secs());
            Some((id, path))
        })
        .collect();
    lists.sort();
    lists
}

/// The site an http(s) URL belongs to: its lowercase host without a leading "www.".
pub fn site_of(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = if host_port.starts_with('[') {
        host_port.split_inclusive(']').next()?
    } else {
        host_port.split(':').next()?
    };
    let host = host.to_ascii_lowercase();
    let site = host.strip_prefix("www.").unwrap_or(&host);
    (!site.is_empty()).then(|| site.to_string())
}

/// Sites where blocking is off, one per line in a text file. A site covers its subdomains.
pub struct Allowlist {
    path: PathBuf,
    sites: BTreeSet<String>,
}

impl Allowlist {
    pub fn load(path: PathBuf) -> Self {
        let sites = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim().to_ascii_lowercase())
            // Hosts in URLs are ASCII (punycode); anything else would fail to compile.
            .filter(|l| !l.is_empty() && l.is_ascii() && !l.contains(char::is_whitespace))
            .collect();
        Allowlist { path, sites }
    }

    pub fn covers(&self, site: &str) -> bool {
        self.sites.iter().any(|s| within(site, s))
    }

    /// Part of the compiled lists' identifiers, so they're compiled again when the sites change.
    pub fn tag(&self) -> String {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::hash::DefaultHasher::new();
        self.sites.hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    }

    /// The rule appended to every block list: on pages of these sites (and their
    /// subdomains) the list's earlier rules don't apply. WebKit matches `if-domain`
    /// against the top-level page, so it decides before each request, iframes included.
    pub fn exception_rule(&self) -> Option<String> {
        if self.sites.is_empty() {
            return None;
        }
        let domains: Vec<String> = self.sites.iter().map(|s| format!("*{s}")).collect();
        Some(
            serde_json::json!({
                "trigger": { "url-filter": ".*", "if-domain": domains },
                "action": { "type": "ignore-previous-rules" },
            })
            .to_string(),
        )
    }

    /// Turns blocking for `site` off, or back on if it was off; returns whether it's now off.
    /// The sites stay as they were if the file can't be written.
    pub fn toggle(&mut self, site: &str) -> std::io::Result<bool> {
        let mut sites = self.sites.clone();
        let off = if self.covers(site) {
            sites.retain(|s| !within(site, s));
            false
        } else {
            sites.insert(site.to_string());
            true
        };
        let text: String = sites.iter().map(|s| format!("{s}\n")).collect();
        std::fs::write(&self.path, text)?;
        self.sites = sites;
        Ok(off)
    }
}

/// A block list's JSON with `rule` appended as its last rule.
pub fn with_rule(list: &str, rule: Option<&str>) -> Option<String> {
    let Some(rule) = rule else {
        return Some(list.to_string());
    };
    let body = list.trim_end().strip_suffix(']')?.trim_end();
    let separator = if body.trim_start() == "[" { "" } else { "," };
    Some(format!("{body}{separator}{rule}]"))
}

/// `site` is `entry` or one of its subdomains.
fn within(site: &str, entry: &str) -> bool {
    site == entry || site.strip_suffix(entry).is_some_and(|p| p.ends_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites() {
        assert_eq!(
            site_of("https://www.Example.com/a?b").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            site_of("http://user:pw@news.example.com:8080/").as_deref(),
            Some("news.example.com")
        );
        assert_eq!(site_of("https://[::1]:8080/").as_deref(), Some("[::1]"));
        assert_eq!(site_of("about:blank"), None);
        assert_eq!(site_of("file:///etc/hosts"), None);
    }

    #[test]
    fn allowlist_covers_subdomains_and_toggles() {
        let dir = std::env::temp_dir().join(format!("quill-allowlist-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("unblocked-sites.txt");
        let mut list = Allowlist::load(path.clone());
        assert!(list.toggle("example.com").unwrap());
        assert!(list.covers("example.com") && list.covers("news.example.com"));
        assert!(!list.covers("badexample.com"));
        let reloaded = Allowlist::load(path.clone());
        assert!(reloaded.covers("example.com"));
        // Toggling from a subdomain turns the covering site back on.
        assert!(!list.toggle("news.example.com").unwrap());
        assert!(!list.covers("example.com"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failed_save_leaves_sites_unchanged() {
        let path = std::env::temp_dir()
            .join(format!("quill-missing-{}", std::process::id()))
            .join("unblocked-sites.txt");
        let mut list = Allowlist::load(path);
        assert!(list.toggle("example.com").is_err());
        assert!(!list.covers("example.com"));
        assert_eq!(list.exception_rule(), None);
    }

    #[test]
    fn exception_rule_is_appended() {
        let dir = std::env::temp_dir().join(format!("quill-rule-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut list = Allowlist::load(dir.join("unblocked-sites.txt"));
        assert_eq!(list.exception_rule(), None);
        let empty_tag = list.tag();
        list.toggle("example.com").unwrap();
        assert_ne!(list.tag(), empty_tag);
        let rule = list.exception_rule().unwrap();
        let json = with_rule("[{\"a\":1}]\n", Some(&rule)).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed[1]["trigger"]["if-domain"][0], "*example.com");
        assert_eq!(parsed[1]["action"]["type"], "ignore-previous-rules");
        assert_eq!(with_rule("[ ]", Some("{}")).as_deref(), Some("[{}]"));
        assert_eq!(with_rule("not a list", Some("{}")), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
