use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params};
use serde::Serialize;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS visits (
    url TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    visited_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS visits_visited_at ON visits (visited_at);
CREATE INDEX IF NOT EXISTS visits_url ON visits (url);
";

#[derive(Debug, Serialize)]
pub struct Entry {
    pub url: String,
    pub title: String,
    pub visited_at: i64,
}

pub struct History {
    conn: Connection,
}

impl History {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(SCHEMA)?;
        Ok(History { conn })
    }

    /// Returns the row id, so the title can be filled in once the page sets it.
    pub fn add_visit(&self, url: &str, title: &str) -> rusqlite::Result<i64> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        self.conn.execute(
            "INSERT INTO visits (url, title, visited_at) VALUES (?1, ?2, ?3)",
            params![url, title, now],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn set_title(&self, visit: i64, title: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE visits SET title = ?1 WHERE rowid = ?2",
            params![title, visit],
        )?;
        Ok(())
    }

    /// Most recent visit per URL whose URL or title contains `query`, newest first.
    pub fn search(&self, query: &str, limit: usize) -> rusqlite::Result<Vec<Entry>> {
        let escaped = query
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("%{escaped}%");
        // SQLite takes the bare `title` from the row that holds MAX(visited_at).
        let mut stmt = self.conn.prepare(
            "SELECT url, title, MAX(visited_at) AS last FROM visits
             WHERE url LIKE ?1 ESCAPE '\\' OR title LIKE ?1 ESCAPE '\\'
             GROUP BY url ORDER BY last DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![pattern, limit as i64], |row| {
            Ok(Entry {
                url: row.get(0)?,
                title: row.get(1)?,
                visited_at: row.get(2)?,
            })
        })?;
        rows.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::History;
    use std::path::Path;

    #[test]
    fn search_matches_url_or_title_and_escapes_wildcards() {
        let h = History::open(Path::new(":memory:")).unwrap();
        let a = h.add_visit("https://example.com/", "").unwrap();
        h.set_title(a, "Example Domain").unwrap();
        h.add_visit("https://rust-lang.org/", "Rust 100%").unwrap();
        h.add_visit("https://example.com/", "Example Domain")
            .unwrap();

        let all = h.search("", 10).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(h.search("example", 10).unwrap()[0].title, "Example Domain");
        assert_eq!(h.search("Rust", 10).unwrap().len(), 1);
        assert_eq!(h.search("100%", 10).unwrap().len(), 1);
        assert_eq!(h.search("%", 10).unwrap().len(), 1);
        assert_eq!(h.search("nothing", 10).unwrap().len(), 0);
        assert_eq!(h.search("", 1).unwrap().len(), 1);
    }
}
