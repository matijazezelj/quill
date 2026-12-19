use std::collections::HashSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    /// Quickmark name, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// The bookmarks in `bookmarks.json`, in the order they were added.
pub struct Bookmarks {
    path: PathBuf,
    list: Vec<Bookmark>,
}

/// A quickmark name is typed where a URL could be, so it has to be one short word
/// that can't be mistaken for an address.
pub fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.chars().count())
        && !name.contains(|c: char| c.is_whitespace() || c.is_control())
        && !name.contains("://")
}

impl Bookmarks {
    /// A missing file is an empty store. One that can't be read or parsed is moved
    /// aside to `bookmarks.json.broken`, so the next save doesn't destroy what the
    /// user may have been editing by hand.
    pub fn load(path: PathBuf) -> Self {
        let list = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.to_string()),
        };
        let list = list.unwrap_or_else(|e| {
            let broken = path.with_extension("json.broken");
            eprintln!(
                "quill: ignoring unreadable bookmarks {} (kept as {}): {e}",
                path.display(),
                broken.display()
            );
            if let Err(e) = std::fs::rename(&path, &broken) {
                eprintln!("quill: cannot move {} aside: {e}", path.display());
            }
            Vec::new()
        });
        Bookmarks {
            path,
            list: tidy(list),
        }
    }

    pub fn all(&self) -> &[Bookmark] {
        &self.list
    }

    pub fn get(&self, url: &str) -> Option<&Bookmark> {
        self.list.iter().find(|b| b.url == url)
    }

    pub fn by_name(&self, name: &str) -> Option<&Bookmark> {
        self.list.iter().find(|b| b.name.as_deref() == Some(name))
    }

    /// Adds the page or updates the one already there (same URL), then saves.
    /// `name` is left alone when `None` and cleared when empty; a name another page
    /// had moves to this one. An empty title doesn't replace a stored one.
    pub fn set(&mut self, url: &str, title: &str, name: Option<&str>) -> Result<(), String> {
        let name = name.map(|n| (!n.is_empty()).then_some(n));
        if let Some(Some(n)) = name {
            if !valid_name(n) {
                return Err(
                    "A quickmark name is 1 to 32 characters, without spaces or \"://\".".into(),
                );
            }
            for other in &mut self.list {
                if other.url != url && other.name.as_deref() == Some(n) {
                    other.name = None;
                }
            }
        }
        let name = name.map(|n| n.map(str::to_string));
        match self.list.iter_mut().find(|b| b.url == url) {
            Some(bookmark) => {
                if !title.is_empty() {
                    bookmark.title = title.to_string();
                }
                if let Some(name) = name {
                    bookmark.name = name;
                }
            }
            None => self.list.push(Bookmark {
                url: url.to_string(),
                title: title.to_string(),
                name: name.flatten(),
            }),
        }
        self.save();
        Ok(())
    }

    /// False when the URL wasn't bookmarked.
    pub fn remove(&mut self, url: &str) -> bool {
        let before = self.list.len();
        self.list.retain(|b| b.url != url);
        let removed = self.list.len() != before;
        if removed {
            self.save();
        }
        removed
    }

    /// Written to a temporary file and renamed, so a crash never leaves half a file.
    /// Pretty-printed because people edit it.
    fn save(&self) {
        let tmp = self.path.with_extension("json.tmp");
        let result = serde_json::to_vec_pretty(&self.list)
            .map_err(std::io::Error::other)
            .and_then(|bytes| std::fs::write(&tmp, bytes))
            .and_then(|()| std::fs::rename(&tmp, &self.path));
        if let Err(e) = result {
            eprintln!("quill: cannot save bookmarks {}: {e}", self.path.display());
        }
    }
}

/// What a hand-edited file may get wrong: a repeated URL keeps its first entry, a
/// name that isn't valid or is already taken is dropped while its bookmark stays.
/// Repeated URLs go first, so an entry that is thrown away can't claim a name.
fn tidy(mut list: Vec<Bookmark>) -> Vec<Bookmark> {
    let mut urls = HashSet::new();
    list.retain(|b| urls.insert(b.url.clone()));
    let mut names = HashSet::new();
    for bookmark in &mut list {
        if let Some(name) = &bookmark.name
            && !(valid_name(name) && names.insert(name.clone()))
        {
            bookmark.name = None;
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("quill-bookmarks-{label}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(bookmarks: &Bookmarks) -> Vec<(&str, Option<&str>)> {
        bookmarks
            .all()
            .iter()
            .map(|b| (b.url.as_str(), b.name.as_deref()))
            .collect()
    }

    #[test]
    fn round_trip_and_missing_file() {
        let dir = temp_dir("round-trip");
        let path = dir.join("bookmarks.json");

        let mut bookmarks = Bookmarks::load(path.clone());
        assert!(bookmarks.all().is_empty());
        assert!(!path.exists());

        bookmarks
            .set("https://example.com/", "Example", None)
            .unwrap();
        bookmarks
            .set("https://news.ycombinator.com/", "HN", Some("hn"))
            .unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("[\n"));
        assert!(!text.contains("null"));
        assert!(!dir.join("bookmarks.json.tmp").exists());

        let reloaded = Bookmarks::load(path);
        assert_eq!(reloaded.all(), bookmarks.all());
        assert_eq!(
            reloaded.all(),
            [
                Bookmark {
                    url: "https://example.com/".into(),
                    title: "Example".into(),
                    name: None,
                },
                Bookmark {
                    url: "https://news.ycombinator.com/".into(),
                    title: "HN".into(),
                    name: Some("hn".into()),
                },
            ]
        );
        assert_eq!(
            reloaded.by_name("hn").unwrap().url,
            "https://news.ycombinator.com/"
        );
        assert_eq!(reloaded.by_name("HN"), None);
        assert_eq!(
            reloaded.get("https://example.com/").unwrap().title,
            "Example"
        );
        assert_eq!(reloaded.get("https://example.com"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn broken_file_is_moved_aside_not_lost() {
        let dir = temp_dir("broken");
        let path = dir.join("bookmarks.json");
        let broken = dir.join("bookmarks.json.broken");

        std::fs::write(&path, "[{\"url\": \"https://example.com/\", oops").unwrap();
        let mut bookmarks = Bookmarks::load(path.clone());
        assert!(bookmarks.all().is_empty());
        assert!(!path.exists());
        assert_eq!(
            std::fs::read_to_string(&broken).unwrap(),
            "[{\"url\": \"https://example.com/\", oops"
        );

        bookmarks.set("https://example.org/", "Org", None).unwrap();
        assert_eq!(Bookmarks::load(path.clone()).all().len(), 1);
        assert!(std::fs::read_to_string(&broken).unwrap().ends_with("oops"));

        // Not valid UTF-8, and it replaces the older broken file.
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        assert!(Bookmarks::load(path.clone()).all().is_empty());
        assert_eq!(std::fs::read(&broken).unwrap(), [0xff, 0xfe]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn update_keeps_position_and_a_title_unless_given_a_new_one() {
        let dir = temp_dir("update");
        let mut bookmarks = Bookmarks::load(dir.join("bookmarks.json"));
        bookmarks.set("https://a.example/", "A", None).unwrap();
        bookmarks.set("https://b.example/", "B", None).unwrap();
        bookmarks.set("https://c.example/", "", None).unwrap();

        bookmarks.set("https://a.example/", "", None).unwrap();
        assert_eq!(bookmarks.all()[0].title, "A");
        bookmarks.set("https://a.example/", "Alpha", None).unwrap();
        let titles: Vec<&str> = bookmarks.all().iter().map(|b| b.title.as_str()).collect();
        assert_eq!(titles, ["Alpha", "B", ""]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn name_is_kept_cleared_or_set() {
        let dir = temp_dir("name");
        let path = dir.join("bookmarks.json");
        let mut bookmarks = Bookmarks::load(path.clone());
        let url = "https://example.com/";

        bookmarks.set(url, "Example", Some("ex")).unwrap();
        bookmarks.set(url, "Example", None).unwrap();
        assert_eq!(bookmarks.get(url).unwrap().name.as_deref(), Some("ex"));
        bookmarks.set(url, "Example", Some("")).unwrap();
        assert_eq!(bookmarks.get(url).unwrap().name, None);
        assert_eq!(bookmarks.by_name("ex"), None);
        bookmarks.set(url, "Example", Some("e")).unwrap();
        assert_eq!(bookmarks.by_name("e").unwrap().url, url);

        // A refused name changes nothing, in memory or on disk.
        assert!(bookmarks.set(url, "Changed", Some("two words")).is_err());
        assert!(
            bookmarks
                .set("https://new.example/", "New", Some("a://b"))
                .is_err()
        );
        assert_eq!(names(&bookmarks), [(url, Some("e"))]);
        assert_eq!(bookmarks.get(url).unwrap().title, "Example");
        assert_eq!(Bookmarks::load(path).all(), bookmarks.all());

        bookmarks
            .set("https://new.example/", "New", Some(""))
            .unwrap();
        assert_eq!(bookmarks.get("https://new.example/").unwrap().name, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn name_moves_to_the_page_that_takes_it() {
        let dir = temp_dir("move");
        let path = dir.join("bookmarks.json");
        let mut bookmarks = Bookmarks::load(path.clone());
        bookmarks
            .set("https://a.example/", "A", Some("go"))
            .unwrap();
        bookmarks
            .set("https://b.example/", "B", Some("go"))
            .unwrap();
        assert_eq!(
            names(&bookmarks),
            [
                ("https://a.example/", None),
                ("https://b.example/", Some("go"))
            ]
        );
        bookmarks
            .set("https://b.example/", "B", Some("go"))
            .unwrap();
        assert_eq!(bookmarks.by_name("go").unwrap().url, "https://b.example/");
        bookmarks
            .set("https://c.example/", "C", Some("Go"))
            .unwrap();
        assert_eq!(bookmarks.by_name("go").unwrap().url, "https://b.example/");
        assert_eq!(Bookmarks::load(path).all(), bookmarks.all());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn remove_forgets_the_page() {
        let dir = temp_dir("remove");
        let path = dir.join("bookmarks.json");
        let mut bookmarks = Bookmarks::load(path.clone());
        bookmarks.set("https://a.example/", "A", Some("a")).unwrap();
        bookmarks.set("https://b.example/", "B", None).unwrap();

        assert!(!bookmarks.remove("https://c.example/"));
        assert!(bookmarks.remove("https://a.example/"));
        assert!(!bookmarks.remove("https://a.example/"));
        assert_eq!(bookmarks.by_name("a"), None);
        assert_eq!(names(&bookmarks), [("https://b.example/", None)]);
        assert_eq!(Bookmarks::load(path).all(), bookmarks.all());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failed_save_still_keeps_the_bookmark() {
        let path = std::env::temp_dir()
            .join(format!("quill-bookmarks-missing-{}", std::process::id()))
            .join("bookmarks.json");
        let mut bookmarks = Bookmarks::load(path.clone());
        bookmarks
            .set("https://example.com/", "Example", Some("ex"))
            .unwrap();
        assert!(bookmarks.by_name("ex").is_some());
        assert!(!path.exists());
    }

    #[test]
    fn valid_names() {
        for name in ["a", "hn", "HN", "work/mail", "c++", "čć", "a:b", "a//b"] {
            assert!(valid_name(name), "{name:?}");
        }
        for name in [
            "",
            " ",
            "two words",
            "tab\there",
            "nl\n",
            "a\u{a0}b",
            "nul\0",
            "x://y",
        ] {
            assert!(!valid_name(name), "{name:?}");
        }
        assert!(valid_name(&"a".repeat(32)));
        assert!(!valid_name(&"a".repeat(33)));
        assert!(valid_name(&"č".repeat(32)));
        assert!(!valid_name(&"č".repeat(33)));
    }

    #[test]
    fn hand_edited_file_is_tidied() {
        let dir = temp_dir("hand-edited");
        let path = dir.join("bookmarks.json");
        std::fs::write(
            &path,
            r#"[
                {"url": "https://a.example/", "title": "A", "name": "a"},
                {"url": "https://a.example/", "title": "Again", "name": "again"},
                {"url": "https://b.example/", "title": "B", "name": "a"},
                {"url": "https://c.example/", "title": "C", "name": "two words"},
                {"url": "https://d.example/", "title": "D", "name": ""},
                {"url": "https://e.example/", "title": "E", "name": "again"},
                {"url": "https://f.example/", "title": "F"}
            ]"#,
        )
        .unwrap();
        let bookmarks = Bookmarks::load(path.clone());
        assert_eq!(
            names(&bookmarks),
            [
                ("https://a.example/", Some("a")),
                ("https://b.example/", None),
                ("https://c.example/", None),
                ("https://d.example/", None),
                ("https://e.example/", Some("again")),
                ("https://f.example/", None),
            ]
        );
        assert_eq!(bookmarks.all()[0].title, "A");
        assert!(path.exists());
        assert!(!dir.join("bookmarks.json.broken").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
