use std::path::{Component, Path, PathBuf};

/// The destination must be a plain, visible file name directly inside the
/// downloads folder; a page- or server-chosen name must not steer the file
/// anywhere else or hide it, and a NUL never belongs in a file name.
pub fn is_safe_destination(path: &Path, downloads: &Path) -> bool {
    let plain_name = match path.components().next_back() {
        Some(Component::Normal(name)) => {
            let name = name.as_encoded_bytes();
            !name.starts_with(b".") && !name.contains(&0)
        }
        _ => false,
    };
    plain_name && path.parent() == Some(downloads)
}

/// Two downloads of the same name started together would get the same file
/// if only the disk were checked, so names still in flight are skipped too.
/// The " (n)" suffix is the one wry uses.
pub fn unique_destination(path: &Path, in_flight: &[PathBuf]) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let (base, ext) = match name.split_once('.') {
        Some((base, ext)) => (base.to_string(), format!(".{ext}")),
        None => (name.to_string(), String::new()),
    };
    let mut candidate = path.to_path_buf();
    let mut n = 1;
    while candidate.exists() || in_flight.contains(&candidate) {
        candidate.set_file_name(format!("{base} ({n}){ext}"));
        n += 1;
    }
    candidate
}

/// Marks a downloaded file the way browsers do, so Gatekeeper checks it on open.
#[cfg(target_os = "macos")]
pub fn quarantine(path: &Path) -> Result<(), String> {
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let value = format!("0081;{now:x};quill;");
    let status = Command::new("/usr/bin/xattr")
        .args(["-w", "com.apple.quarantine", &value])
        .arg(path)
        .status();
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("xattr failed for {}: {s}", path.display())),
        Err(e) => Err(format!("cannot run xattr for {}: {e}", path.display())),
    }
}

/// Linux has no Gatekeeper and no check on open that a mark would feed.
#[cfg(not(target_os = "macos"))]
pub fn quarantine(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{is_safe_destination, unique_destination};
    use std::path::{Path, PathBuf};

    #[test]
    fn skips_names_in_flight() {
        let dir = Path::new("/nonexistent-quill-test");
        let a = dir.join("a.tar.gz");
        assert_eq!(unique_destination(&a, &[]), a);
        let taken = vec![a.clone(), dir.join("a (1).tar.gz")];
        assert_eq!(
            unique_destination(&a, &taken),
            PathBuf::from("/nonexistent-quill-test/a (2).tar.gz")
        );
    }

    #[test]
    fn only_plain_files_in_downloads() {
        let dl = Path::new("/Users/me/Downloads");
        assert!(is_safe_destination(
            Path::new("/Users/me/Downloads/a.pdf"),
            dl
        ));
        assert!(is_safe_destination(
            Path::new("/Users/me/Downloads/a (1).pdf"),
            dl
        ));
        assert!(!is_safe_destination(
            Path::new("/Users/me/Downloads/sub/a.pdf"),
            dl
        ));
        assert!(!is_safe_destination(
            Path::new("/Users/me/Downloads/.."),
            dl
        ));
        assert!(!is_safe_destination(Path::new("/etc/passwd"), dl));
        assert!(!is_safe_destination(Path::new("/Users/me/Downloads"), dl));
    }

    /// quill pushes the page's suggested name onto the downloads folder.
    #[test]
    fn suggested_names_stay_in_downloads() {
        let dl = Path::new("/Users/me/Downloads");
        let dest = |name: &str| dl.join(name);
        assert!(is_safe_destination(&dest("export.csv"), dl));
        assert!(!is_safe_destination(&dest("../escape.csv"), dl));
        assert!(!is_safe_destination(&dest("a/../../escape.csv"), dl));
        assert!(!is_safe_destination(&dest(".."), dl));
        assert!(!is_safe_destination(&dest("/etc/passwd"), dl));
        assert!(!is_safe_destination(
            &dest("/Users/me/Downloads/a.csv/.."),
            dl
        ));
        assert!(!is_safe_destination(&dest(".zshrc"), dl));
        assert!(!is_safe_destination(&dest("a\0b.csv"), dl));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn quarantine_reports_failure() {
        use super::quarantine;
        use std::process::Command;
        let path = std::env::temp_dir().join(format!("quill-test-{}", std::process::id()));
        std::fs::write(&path, b"x").unwrap();
        let marked = quarantine(&path);
        let value = Command::new("/usr/bin/xattr")
            .args(["-p", "com.apple.quarantine"])
            .arg(&path)
            .output()
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(marked, Ok(()));
        assert!(String::from_utf8_lossy(&value.stdout).contains(";quill;"));
        assert!(quarantine(&path).is_err());
    }
}
