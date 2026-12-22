use std::collections::HashSet;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
pub use uuid::Uuid;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SavedTab {
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Session {
    pub active: usize,
    pub tabs: Vec<SavedTab>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct NamedSession {
    pub id: Uuid,
    pub name: String,
    pub color: String,
    pub session: Session,
}

impl NamedSession {
    pub fn new(name: String, color: String) -> Self {
        Self {
            id: Uuid::new_v4(),
            name,
            color,
            session: Session::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Sessions {
    pub active: Uuid,
    pub previous: Option<Uuid>,
    pub sessions: Vec<NamedSession>,
}

impl Sessions {
    pub fn active(&self) -> &NamedSession {
        self.sessions.iter().find(|s| s.id == self.active).unwrap()
    }

    fn validate(&self) -> Result<(), String> {
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for entry in &self.sessions {
            if entry.id.is_nil() || !ids.insert(entry.id) {
                return Err("invalid or duplicate session ID".into());
            }
            if entry.name.is_empty()
                || entry.name != entry.name.trim()
                || entry.name.chars().any(char::is_control)
                || !names.insert(entry.name.to_lowercase())
            {
                return Err("invalid or duplicate session name".into());
            }
            if !entry
                .color
                .strip_prefix('#')
                .is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return Err("expected a session color like #80b5ff".into());
            }
            if entry.session.active >= entry.session.tabs.len().max(1) {
                return Err("invalid active tab".into());
            }
        }
        if !ids.contains(&self.active)
            || self
                .previous
                .is_some_and(|id| id == self.active || !ids.contains(&id))
        {
            return Err("invalid active or previous session".into());
        }
        Ok(())
    }
}

pub struct Store {
    path: PathBuf,
    pub data: Sessions,
    pending: Option<std::thread::JoinHandle<Result<Sessions, String>>>,
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self, String> {
        let path = dir.join("sessions.json");
        let backup = path.with_extension("json.bak");
        let problem = match read(&path)?.map(|bytes| decode(&path, &bytes)) {
            Some(Ok(data)) => {
                return Ok(Self {
                    path,
                    data,
                    pending: None,
                });
            }
            Some(Err(error)) => Some(error),
            None => None,
        };
        let data = if let Some(bytes) = read(&backup)? {
            let data = decode(&backup, &bytes)?;
            eprintln!("quill: recovering {} from backup", path.display());
            data
        } else if let Some(error) = problem {
            return Err(error);
        } else {
            let data = migrate(&dir.join("session.json"))?;
            write(&backup, &data)?;
            data
        };
        write(&path, &data)?;
        Ok(Self {
            path,
            data,
            pending: None,
        })
    }

    pub fn saving(&self) -> bool {
        self.pending.is_some()
    }

    pub fn save_background(&mut self, data: Sessions, notify: impl FnOnce() + Send + 'static) {
        assert!(!self.saving());
        if data == self.data {
            return;
        }
        let path = self.path.clone();
        let previous = self.data.clone();
        self.pending = Some(std::thread::spawn(move || {
            let result = persist(&path, &previous, data);
            notify();
            result
        }));
    }

    pub fn finish(&mut self) -> Result<(), String> {
        if let Some(worker) = self.pending.take() {
            self.data = worker.join().map_err(|_| "session writer stopped")??;
        }
        Ok(())
    }

    pub fn save(&mut self, data: Sessions) -> Result<(), String> {
        // A session edit or quit supersedes any queued snapshot. Always wait for
        // the writer before reusing its temporary files and rotating the backup.
        if let Err(e) = self.finish() {
            eprintln!("quill: previous session save failed: {e}");
        }
        if data != self.data {
            self.data = persist(&self.path, &self.data, data)?;
        }
        Ok(())
    }
}

fn persist(path: &Path, previous: &Sessions, data: Sessions) -> Result<Sessions, String> {
    data.validate()?;
    // Never rotate a possibly corrupted file over the last validated snapshot.
    write(&path.with_extension("json.bak"), previous)?;
    write(path, &data)?;
    Ok(data)
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn migrate(path: &Path) -> Result<Sessions, String> {
    let mut first = NamedSession::new("Default".into(), "#80b5ff".into());
    if let Some(bytes) = read(path)? {
        first.session = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            eprintln!(
                "quill: invalid legacy session {}: {e}, starting empty",
                path.display()
            );
            Session::default()
        });
        // A private tab after the last normal one used to save a past-end index.
        let last = first.session.tabs.len().saturating_sub(1);
        first.session.active = first.session.active.min(last);
    }
    Ok(Sessions {
        active: first.id,
        previous: None,
        sessions: vec![first],
    })
}

fn decode(path: &Path, bytes: &[u8]) -> Result<Sessions, String> {
    let data: Sessions =
        serde_json::from_slice(bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    data.validate()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(data)
}

fn write(path: &Path, data: &Sessions) -> Result<(), String> {
    let tmp = path.with_added_extension("tmp");
    let bytes = serde_json::to_vec(data).map_err(|e| e.to_string())?;
    fs::File::create(&tmp)
        .and_then(|mut file| {
            file.write_all(&bytes)?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&tmp, path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir() -> PathBuf {
        let path = std::env::temp_dir().join(format!("quill-session-test-{}", Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn damaged_legacy_file_stays_intact_and_starts_empty() {
        for bytes in ["", "not JSON"] {
            let dir = test_dir();
            let path = dir.join("session.json");
            fs::write(&path, bytes).unwrap();
            let store = Store::open(&dir).unwrap();
            assert!(store.data.active().session.tabs.is_empty());
            assert_eq!(fs::read_to_string(path).unwrap(), bytes);
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn migrates_once_and_preserves_sessions_across_restarts() {
        let dir = test_dir();
        let legacy = dir.join("session.json");
        fs::write(
            &legacy,
            r#"{"active":1,"tabs":[{"title":"Example","url":"https://example.com/"}]}"#,
        )
        .unwrap();
        let mut store = Store::open(&dir).unwrap();
        assert_eq!(store.data.active().session.active, 0);
        assert_eq!(store.data.active().session.tabs[0].title, "Example");
        let mut next = store.data.clone();
        assert!(!next.active().session.tabs[0].pinned);
        next.sessions[0].session.tabs[0].pinned = true;
        let work = NamedSession::new("Work".into(), "#2DA60A".into());
        next.previous = Some(next.active);
        next.active = work.id;
        next.sessions.push(work);
        store.save(next.clone()).unwrap();
        fs::write(&legacy, "ignored").unwrap();
        assert_eq!(Store::open(&dir).unwrap().data, next);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn recovers_corrupt_or_missing_primary_from_last_good_save() {
        let dir = test_dir();
        let mut store = Store::open(&dir).unwrap();
        let mut good = store.data.clone();
        good.sessions[0].name = "Research".into();
        store.save(good.clone()).unwrap();
        let mut next = good.clone();
        next.sessions[0].name = "Reading".into();
        store.save(next.clone()).unwrap();
        store.save(next.clone()).unwrap();
        next.active = Uuid::new_v4();
        fs::write(&store.path, serde_json::to_vec(&next).unwrap()).unwrap();
        assert_eq!(Store::open(&dir).unwrap().data, good);
        fs::remove_file(&store.path).unwrap();
        assert_eq!(Store::open(&dir).unwrap().data, good);
        fs::write(&store.path, "{").unwrap();
        assert_eq!(Store::open(&dir).unwrap().data, good);
        fs::write(&store.path, "{").unwrap();
        fs::write(dir.join("sessions.json.bak"), "broken").unwrap();
        assert!(Store::open(&dir).is_err());
        assert_eq!(fs::read_to_string(&store.path).unwrap(), "{");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn edit_waits_for_pending_save_and_backs_it_up() {
        let dir = test_dir();
        let mut store = Store::open(&dir).unwrap();
        let mut first = store.data.clone();
        first.sessions[0].name = "First".into();
        store.save_background(first.clone(), || {});
        let mut next = first.clone();
        next.sessions[0].name = "Next".into();
        store.save(next.clone()).unwrap();
        assert_eq!(Store::open(&dir).unwrap().data, next);
        fs::remove_file(&store.path).unwrap();
        assert_eq!(Store::open(&dir).unwrap().data, first);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_background_write_keeps_last_good_snapshot() {
        let dir = test_dir();
        let mut store = Store::open(&dir).unwrap();
        let original = store.data.clone();
        let mut next = original.clone();
        next.sessions[0].name = "Next".into();
        fs::create_dir(dir.join("sessions.json.tmp")).unwrap();
        store.save_background(next, || {});
        assert!(store.finish().is_err());
        assert_eq!(store.data, original);
        assert_eq!(Store::open(&dir).unwrap().data, original);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_or_failed_save_keeps_previous_state() {
        let dir = test_dir();
        let mut store = Store::open(&dir).unwrap();
        let original = store.data.clone();
        let mut next = original.clone();
        next.sessions.push(next.active().clone());
        next.sessions[1].name = "Work".into();
        assert!(store.save(next.clone()).is_err());
        next.sessions[1].id = Uuid::new_v4();
        next.sessions[1].name = "default".into();
        assert!(store.save(next.clone()).is_err());
        next.sessions[1].name = "Work".into();
        fs::create_dir(dir.join("sessions.json.tmp")).unwrap();
        assert!(store.save(next).is_err());
        assert_eq!(store.data, original);
        assert_eq!(Store::open(&dir).unwrap().data, original);
        fs::remove_dir_all(dir).unwrap();
    }
}
