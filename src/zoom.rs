use std::collections::BTreeMap;
use std::path::PathBuf;

const LADDER: [f64; 13] = [
    0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0,
];

/// Far below the narrowest gap between rungs, so a level that went through JSON still
/// counts as the rung it was saved from.
const TOLERANCE: f64 = 0.001;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    In,
    Out,
    Reset,
}

/// Page zoom remembered per site. Only sites that differ from 1.0 are kept.
pub struct Zoom {
    path: PathBuf,
    levels: BTreeMap<String, f64>,
}

impl Zoom {
    /// A missing file is an empty store; a broken one is logged. Levels outside the
    /// ladder's range are dropped, so a hand-edited file cannot make a page unusable.
    pub fn load(path: PathBuf) -> Self {
        let mut levels: BTreeMap<String, f64> = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                eprintln!("quill: ignoring unreadable zoom {}: {e}", path.display());
                BTreeMap::new()
            }),
            Err(_) => BTreeMap::new(),
        };
        levels.retain(|_, level| level.is_finite() && (0.5..=3.0).contains(level));
        Self { path, levels }
    }

    /// 1.0 for a site with no saved zoom.
    pub fn level(&self, site: &str) -> f64 {
        self.levels.get(site).copied().unwrap_or(1.0)
    }

    /// Moves the site one step and saves; returns the new level.
    pub fn step(&mut self, site: &str, step: Step) -> f64 {
        let level = stepped(self.level(site), step);
        if (level - 1.0).abs() < TOLERANCE {
            self.levels.remove(site);
        } else {
            self.levels.insert(site.to_string(), level);
        }
        self.save();
        level
    }

    /// Written to a temporary file and renamed, so a crash never leaves half a file.
    fn save(&self) {
        let tmp = self.path.with_extension("json.tmp");
        let result = serde_json::to_vec_pretty(&self.levels)
            .map_err(std::io::Error::other)
            .and_then(|bytes| std::fs::write(&tmp, bytes))
            .and_then(|()| std::fs::rename(&tmp, &self.path));
        if let Err(e) = result {
            eprintln!("quill: cannot save zoom {}: {e}", self.path.display());
        }
    }
}

/// The level one step from `current`, staying put at the ends of the ladder.
pub fn stepped(current: f64, step: Step) -> f64 {
    match step {
        Step::In => LADDER.iter().find(|&&rung| rung > current + TOLERANCE),
        Step::Out => LADDER.iter().rfind(|&&rung| rung < current - TOLERANCE),
        Step::Reset => Some(&1.0),
    }
    .copied()
    .unwrap_or(current)
}

/// "110%"
pub fn percent(level: f64) -> String {
    format!("{:.0}%", level * 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("quill-zoom-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < TOLERANCE
    }

    #[test]
    fn walks_the_ladder_and_stops_at_both_ends() {
        let dir = temp_dir("ladder");
        let mut zoom = Zoom::load(dir.join("zoom.json"));
        assert!(close(zoom.level("example.com"), 1.0));

        for &rung in &LADDER[6..] {
            assert!(close(zoom.step("example.com", Step::In), rung));
        }
        assert!(close(zoom.step("example.com", Step::In), 3.0));
        for &rung in LADDER[..12].iter().rev() {
            assert!(close(zoom.step("example.com", Step::Out), rung));
            assert!(close(zoom.level("example.com"), rung));
        }
        assert!(close(zoom.step("example.com", Step::Out), 0.5));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn round_trip_and_reset_removes_the_entry() {
        let dir = temp_dir("round-trip");
        let path = dir.join("zoom.json");
        let mut zoom = Zoom::load(path.clone());
        zoom.step("b.example", Step::In);
        zoom.step("b.example", Step::In);
        zoom.step("a.example", Step::Out);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"a.example\": 0.9,\n  \"b.example\": 1.25\n}"
        );
        assert!(!path.with_extension("json.tmp").exists());

        let mut zoom = Zoom::load(path.clone());
        assert!(close(zoom.level("a.example"), 0.9));
        assert!(close(zoom.level("b.example"), 1.25));
        assert!(close(zoom.level("c.example"), 1.0));

        assert!(close(zoom.step("b.example", Step::Reset), 1.0));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"a.example\": 0.9\n}"
        );
        // Stepping back onto 1.0 is a reset too.
        assert!(close(zoom.step("a.example", Step::In), 1.0));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn off_ladder_level_steps_to_the_nearest_rung() {
        let dir = temp_dir("off-ladder");
        let path = dir.join("zoom.json");
        std::fs::write(&path, r#"{"example.com": 1.2}"#).unwrap();
        let mut zoom = Zoom::load(path.clone());
        assert!(close(zoom.level("example.com"), 1.2));
        assert!(close(zoom.step("example.com", Step::In), 1.25));

        std::fs::write(&path, r#"{"example.com": 1.2}"#).unwrap();
        let mut zoom = Zoom::load(path.clone());
        assert!(close(zoom.step("example.com", Step::Out), 1.1));

        std::fs::write(&path, r#"{"example.com": 2.9}"#).unwrap();
        let mut zoom = Zoom::load(path);
        assert!(close(zoom.step("example.com", Step::In), 3.0));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_broken_and_out_of_range_files() {
        let dir = temp_dir("broken");
        let path = dir.join("zoom.json");
        assert!(Zoom::load(path.clone()).levels.is_empty());

        std::fs::write(&path, "{not json").unwrap();
        assert!(Zoom::load(path.clone()).levels.is_empty());
        std::fs::write(&path, r#"{"example.com": "big"}"#).unwrap();
        assert!(Zoom::load(path.clone()).levels.is_empty());

        std::fs::write(
            &path,
            r#"{"tiny.example": 0.1, "huge.example": 5.0, "negative.example": -1.5, "low.example": 0.5, "high.example": 3.0}"#,
        )
        .unwrap();
        let zoom = Zoom::load(path);
        assert_eq!(
            zoom.levels.keys().collect::<Vec<_>>(),
            ["high.example", "low.example"]
        );
        assert!(close(zoom.level("tiny.example"), 1.0));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failed_save_still_changes_the_level() {
        let path = std::env::temp_dir()
            .join(format!("quill-zoom-missing-{}", std::process::id()))
            .join("zoom.json");
        let mut zoom = Zoom::load(path.clone());
        assert!(close(zoom.step("example.com", Step::In), 1.1));
        assert!(close(zoom.level("example.com"), 1.1));
        assert!(!path.exists());
    }

    #[test]
    fn percent_rounds() {
        assert_eq!(percent(0.67), "67%");
        assert_eq!(percent(1.1), "110%");
        assert_eq!(percent(1.0), "100%");
        assert_eq!(percent(3.0), "300%");
    }
}
