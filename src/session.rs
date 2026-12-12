use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SavedTab {
    pub url: String,
    pub title: String,
}

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Session {
    pub active: usize,
    pub tabs: Vec<SavedTab>,
}

/// A missing or unreadable session is an empty one; a broken file is logged.
pub fn load(path: &Path) -> Session {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Session::default();
    };
    serde_json::from_str(&text).unwrap_or_else(|e| {
        eprintln!("quill: ignoring unreadable session {}: {e}", path.display());
        Session::default()
    })
}

/// Written to a temporary file and renamed, so a crash never leaves half a session.
pub fn save(path: &Path, session: &Session) {
    let tmp = path.with_extension("json.tmp");
    let result = serde_json::to_vec(session)
        .map_err(std::io::Error::other)
        .and_then(|bytes| std::fs::write(&tmp, bytes))
        .and_then(|()| std::fs::rename(&tmp, path));
    if let Err(e) = result {
        eprintln!("quill: cannot save session {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_missing_or_broken_file() {
        let dir = std::env::temp_dir().join(format!("quill-session-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.json");

        assert_eq!(load(&path), Session::default());
        let session = Session {
            active: 1,
            tabs: vec![
                SavedTab {
                    url: "https://example.com/".into(),
                    title: "Example".into(),
                },
                SavedTab {
                    url: "https://news.ycombinator.com/".into(),
                    title: "HN".into(),
                },
            ],
        };
        save(&path, &session);
        assert_eq!(load(&path), session);
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(load(&path), Session::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
