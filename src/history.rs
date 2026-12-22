use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::types::Value;
use rusqlite::{Connection, params, params_from_iter};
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
    titles: std::collections::HashMap<i64, String>,
}

impl History {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(SCHEMA)?;
        Ok(History {
            conn,
            titles: Default::default(),
        })
    }

    /// Returns the row id, so the title can be filled in once the page sets it.
    pub fn add_visit(&self, url: &str, title: &str) -> rusqlite::Result<i64> {
        self.conn.execute(
            "INSERT INTO visits (url, title, visited_at) VALUES (?1, ?2, ?3)",
            params![url, title, now()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn set_title(&mut self, visit: i64, title: String) {
        self.titles.insert(visit, title);
    }

    pub fn flush_titles(&mut self) -> rusqlite::Result<()> {
        if self.titles.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        {
            let mut update = tx.prepare_cached("UPDATE visits SET title = ?1 WHERE rowid = ?2")?;
            for (visit, title) in &self.titles {
                update.execute(params![title, visit])?;
            }
        }
        tx.commit()?;
        self.titles.clear();
        Ok(())
    }

    /// Most recent visit per URL whose URL or title contains `query`, newest first.
    pub fn search(&mut self, query: &str, limit: usize) -> rusqlite::Result<Vec<Entry>> {
        self.flush_titles()?;
        let pattern = like_pattern(query);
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

    /// URLs whose URL or title contains every word, best first. Each visit adds to a
    /// URL's score, recent visits more than old ones, so pages visited often and
    /// lately come first.
    pub fn complete(&mut self, words: &[&str], limit: usize) -> rusqlite::Result<Vec<Entry>> {
        self.flush_titles()?;
        let mut sql = String::from(
            "SELECT url, title, MAX(visited_at) AS last,
               SUM(CASE WHEN visited_at > ?1 - 4 * 86400 THEN 100
                        WHEN visited_at > ?1 - 14 * 86400 THEN 70
                        WHEN visited_at > ?1 - 31 * 86400 THEN 50
                        WHEN visited_at > ?1 - 90 * 86400 THEN 30
                        ELSE 10 END) AS score
             FROM visits WHERE 1",
        );
        for n in 3..words.len() + 3 {
            sql += &format!(" AND (url LIKE ?{n} ESCAPE '\\' OR title LIKE ?{n} ESCAPE '\\')");
        }
        // SQLite takes the bare `title` from the row that holds MAX(visited_at).
        sql += " GROUP BY url ORDER BY score DESC, last DESC LIMIT ?2";
        let values = [Value::Integer(now()), Value::Integer(limit as i64)]
            .into_iter()
            .chain(words.iter().map(|w| Value::Text(like_pattern(w))));
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), |row| {
            Ok(Entry {
                url: row.get(0)?,
                title: row.get(1)?,
                visited_at: row.get(2)?,
            })
        })?;
        rows.collect()
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// A LIKE pattern matching `text` anywhere, with LIKE's wildcards taken literally.
fn like_pattern(text: &str) -> String {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

#[cfg(test)]
mod tests {
    use super::History;
    use std::path::Path;

    #[test]
    fn changing_titles_share_one_update() {
        let mut h = History::open(Path::new(":memory:")).unwrap();
        let id = h.add_visit("https://clock.example", "").unwrap();
        for n in 1..=30 {
            h.set_title(id, format!("tick {n}"));
        }
        assert_eq!(h.conn.total_changes(), 1);
        assert_eq!(h.search("tick 30", 1).unwrap().len(), 1);
        assert_eq!(h.conn.total_changes(), 2);
    }

    #[test]
    fn search_matches_url_or_title_and_escapes_wildcards() {
        let mut h = History::open(Path::new(":memory:")).unwrap();
        let a = h.add_visit("https://example.com/", "").unwrap();
        h.set_title(a, "Example Domain".into());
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

    #[test]
    fn complete_needs_every_word_and_ranks_by_visits() {
        let mut h = History::open(Path::new(":memory:")).unwrap();
        let visit = |url: &str, title: &str, age_days: i64| {
            h.conn
                .execute(
                    "INSERT INTO visits (url, title, visited_at) VALUES (?1, ?2, ?3)",
                    rusqlite::params![url, title, super::now() - age_days * 86400],
                )
                .unwrap();
        };
        visit(
            "https://doc.rust-lang.org/book/",
            "The Rust Programming Language",
            1,
        );
        visit("https://www.rust-lang.org/", "Rust", 200);
        visit("https://www.rust-lang.org/", "Rust", 200);
        visit("https://news.ycombinator.com/", "Hacker News", 1);
        visit("https://news.ycombinator.com/", "Hacker News", 1);
        visit("https://example.com/a_b", "100% sure", 2);

        let mut urls = |words: &[&str]| -> Vec<String> {
            h.complete(words, 10)
                .unwrap()
                .into_iter()
                .map(|e| e.url)
                .collect()
        };
        // Two recent visits beat one recent visit, which beats two old ones; equal
        // scores go newest first.
        assert_eq!(
            urls(&["https"]),
            [
                "https://news.ycombinator.com/",
                "https://doc.rust-lang.org/book/",
                "https://example.com/a_b",
                "https://www.rust-lang.org/"
            ]
        );
        // Words in any order, across URL and title, case-insensitive for ASCII.
        assert_eq!(urls(&["book", "RUST"]), ["https://doc.rust-lang.org/book/"]);
        assert_eq!(
            urls(&["programming", "doc."]),
            ["https://doc.rust-lang.org/book/"]
        );
        assert!(urls(&["rust", "hacker"]).is_empty());
        assert_eq!(urls(&["a_b"]), ["https://example.com/a_b"]);
        assert_eq!(urls(&["100%"]), ["https://example.com/a_b"]);
        assert!(urls(&["a%b"]).is_empty());
        assert_eq!(h.complete(&["https"], 1).unwrap().len(), 1);
        assert_eq!(h.complete(&["rust"], 10).unwrap()[1].title, "Rust");
    }
}
