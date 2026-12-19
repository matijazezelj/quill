//! The other browsers on this machine, for continuing a page quill can't
//! handle. A URL comes from a web page, so it only ever travels as one argv
//! entry or one launch URI: never through a shell, never where an option fits.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Another browser on this machine.
#[derive(Debug, Clone)]
pub struct App {
    pub name: String,
    /// App bundle path on macOS, desktop id on Linux.
    target: String,
}

/// An app as the system lists it, before quill is dropped and names are settled.
struct Found {
    name: String,
    target: String,
    /// Bundle identifier on macOS, desktop id on Linux.
    id: Option<String>,
    /// The bundle on macOS, the executable on Linux.
    path: Option<PathBuf>,
    /// Tells two apps with one name apart.
    origin: String,
}

/// Every app that opens https links, except quill itself, sorted by name. Main thread only.
pub fn browsers() -> Vec<App> {
    let exe = std::env::current_exe().ok().map(|exe| resolved(&exe));
    arrange(imp::found(), imp::OWN_ID, exe.as_deref())
}

/// Opens `url` in `app`. Never through a shell.
pub fn open(app: &App, url: &str) -> Result<(), String> {
    if !is_web_url(url) {
        return Err("only http and https links open in another browser".into());
    }
    imp::open(&app.target, url)
}

fn is_web_url(url: &str) -> bool {
    let starts = |scheme: &str| {
        url.as_bytes()
            .get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme.as_bytes()))
    };
    starts("http://") || starts("https://")
}

fn resolved(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// `exe` is the running executable, already resolved. A development build may
/// carry another id, so the app that holds the executable counts as well.
fn is_quill(found: &Found, own_id: &str, exe: Option<&Path>) -> bool {
    found
        .id
        .as_deref()
        .is_some_and(|id| id.eq_ignore_ascii_case(own_id))
        || matches!((&found.path, exe), (Some(path), Some(exe)) if exe.starts_with(resolved(path)))
}

fn arrange(found: Vec<Found>, own_id: &str, exe: Option<&Path>) -> Vec<App> {
    let mut seen = HashSet::new();
    let found: Vec<Found> = found
        .into_iter()
        .filter(|found| !is_quill(found, own_id, exe) && seen.insert(found.target.clone()))
        .collect();
    let shared = |name: &str| found.iter().filter(|other| other.name == name).count() > 1;
    let mut apps: Vec<App> = found
        .iter()
        .map(|found| App {
            name: if shared(&found.name) {
                format!("{} ({})", found.name, found.origin)
            } else {
                found.name.clone()
            },
            target: found.target.clone(),
        })
        .collect();
    apps.sort_by_cached_key(|app| (app.name.to_lowercase(), app.target.clone()));
    apps
}

#[cfg(target_os = "macos")]
mod imp {
    use std::path::Path;
    use std::process::Command;

    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::{NSArray, NSString, NSURL};

    use super::Found;

    /// The identifier scripts/bundle.sh gives the app.
    pub const OWN_ID: &str = "dev.quill.browser";

    pub fn found() -> Vec<Found> {
        let Some(probe) = NSURL::URLWithString(&NSString::from_str("https://example.com/")) else {
            return Vec::new();
        };
        // SAFETY: AppKit is linked through tao, so the class exists. Plain
        // messages with a live URL; each returns an object we retain.
        let apps: Retained<NSArray<NSURL>> = unsafe {
            let workspace: Retained<AnyObject> = msg_send![class!(NSWorkspace), sharedWorkspace];
            msg_send![&*workspace, URLsForApplicationsToOpenURL: &*probe]
        };
        apps.iter()
            .filter_map(|app| {
                let target = app.path()?.to_string();
                let path = Path::new(&target);
                // SAFETY: plain messages with a live URL; both return nil or
                // an object we retain.
                let id = unsafe {
                    let bundle: Option<Retained<AnyObject>> =
                        msg_send![class!(NSBundle), bundleWithURL: &*app];
                    bundle.and_then(|bundle| -> Option<Retained<NSString>> {
                        msg_send![&*bundle, bundleIdentifier]
                    })
                };
                Some(Found {
                    name: path.file_stem()?.to_string_lossy().into_owned(),
                    id: id.map(|id| id.to_string()),
                    path: Some(path.to_path_buf()),
                    origin: path.parent()?.to_string_lossy().into_owned(),
                    target,
                })
            })
            .collect()
    }

    pub fn open(bundle: &str, url: &str) -> Result<(), String> {
        let mut child = Command::new("/usr/bin/open")
            .arg("-a")
            .arg(bundle)
            .arg(url)
            .spawn()
            .map_err(|e| format!("open: {e}"))?;
        let bundle = bundle.to_string();
        // Reaps the child off the UI thread.
        std::thread::spawn(move || match child.wait() {
            Ok(status) if status.success() => {}
            Ok(status) => eprintln!("quill: open -a {bundle}: {status}"),
            Err(e) => eprintln!("quill: open -a {bundle}: {e}"),
        });
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use gio::prelude::*;

    use super::Found;

    /// packaging/linux/quill.desktop, as it is installed.
    pub const OWN_ID: &str = "quill.desktop";

    fn handlers() -> Vec<gio::AppInfo> {
        gio::AppInfo::all_for_type("x-scheme-handler/https")
    }

    pub fn found() -> Vec<Found> {
        handlers()
            .iter()
            .filter_map(|app| {
                let id = app.id()?.to_string();
                Some(Found {
                    name: app.name().to_string(),
                    target: id.clone(),
                    // Exec is often a bare name, which only PATH can place.
                    path: app.executable().and_then(gio::glib::find_program_in_path),
                    origin: id.clone(),
                    id: Some(id),
                })
            })
            .collect()
    }

    pub fn open(id: &str, url: &str) -> Result<(), String> {
        let app = handlers()
            .into_iter()
            .find(|app| app.id().is_some_and(|other| other == id))
            .ok_or_else(|| format!("{id} is no longer installed"))?;
        app.launch_uris(&[url], None::<&gio::AppLaunchContext>)
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(name: &str, target: &str) -> Found {
        Found {
            name: name.into(),
            target: target.into(),
            id: None,
            path: None,
            origin: format!("from {target}"),
        }
    }

    fn names(apps: &[App]) -> Vec<&str> {
        apps.iter().map(|app| app.name.as_str()).collect()
    }

    #[test]
    fn only_http_and_https_urls_are_web_urls() {
        for url in [
            "http://example.com",
            "https://example.com/a?b=c",
            "HTTPS://EXAMPLE.COM",
            "hTtP://example.com",
        ] {
            assert!(is_web_url(url), "{url}");
        }
        for url in [
            "",
            "http",
            "https:/",
            "https:example.com",
            " https://example.com",
            "-a",
            "--args",
            "-https://example.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://example.com",
            "/Applications/Calculator.app",
            "httpš://example.com",
            "ššš",
        ] {
            assert!(!is_web_url(url), "{url}");
        }
    }

    #[test]
    fn open_refuses_anything_but_a_web_url() {
        let app = App {
            name: "Nowhere".into(),
            target: "/nonexistent/Nowhere.app".into(),
        };
        assert!(open(&app, "file:///etc/passwd").is_err());
        assert!(open(&app, "-a").is_err());
        assert!(open(&app, "").is_err());
    }

    #[test]
    fn quill_is_known_by_its_id() {
        let mut app = found("Quill", "a");
        assert!(!is_quill(&app, "dev.quill.browser", None));
        app.id = Some("Dev.Quill.Browser".into());
        assert!(is_quill(&app, "dev.quill.browser", None));
        app.id = Some("dev.quill.browser.helper".into());
        assert!(!is_quill(&app, "dev.quill.browser", None));
    }

    #[test]
    fn quill_is_known_by_holding_the_running_executable() {
        let exe = Path::new("/nonexistent/Apps/quill.app/Contents/MacOS/quill");
        let mut app = found("Other", "a");
        app.id = Some("some.other.id".into());
        assert!(!is_quill(&app, "dev.quill.browser", Some(exe)));
        app.path = Some("/nonexistent/Apps/quill.app".into());
        assert!(is_quill(&app, "dev.quill.browser", Some(exe)));
        assert!(!is_quill(&app, "dev.quill.browser", None));
        app.path = Some(exe.to_path_buf());
        assert!(is_quill(&app, "dev.quill.browser", Some(exe)));
        // Whole path components: quill.app is not inside "quill".
        app.path = Some("/nonexistent/Apps/quill".into());
        assert!(!is_quill(&app, "dev.quill.browser", Some(exe)));
        app.path = Some("/nonexistent/Apps/Safari.app".into());
        assert!(!is_quill(&app, "dev.quill.browser", Some(exe)));
    }

    #[test]
    fn apps_are_sorted_by_name_whatever_the_case() {
        let apps = arrange(
            vec![found("zen", "z"), found("Safari", "s"), found("arc", "a")],
            "own",
            None,
        );
        assert_eq!(names(&apps), ["arc", "Safari", "zen"]);
    }

    #[test]
    fn an_app_listed_twice_appears_once() {
        let apps = arrange(
            vec![
                found("Safari", "s"),
                found("Arc", "a"),
                found("Safari", "s"),
            ],
            "own",
            None,
        );
        assert_eq!(names(&apps), ["Arc", "Safari"]);
    }

    #[test]
    fn apps_sharing_a_name_say_where_they_are() {
        let apps = arrange(
            vec![
                found("Firefox", "b"),
                found("Safari", "s"),
                found("Firefox", "a"),
            ],
            "own",
            None,
        );
        assert_eq!(
            names(&apps),
            ["Firefox (from a)", "Firefox (from b)", "Safari"]
        );
        assert_eq!(apps[0].target, "a");
    }

    #[test]
    fn quill_is_left_out_and_does_not_count_as_a_namesake() {
        let mut own = found("Safari", "q");
        own.id = Some("own".into());
        let apps = arrange(vec![own, found("Safari", "s")], "own", None);
        assert_eq!(names(&apps), ["Safari"]);
        assert_eq!(apps[0].target, "s");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn this_mac_has_safari_and_no_quill() {
        let apps = browsers();
        assert!(apps.iter().any(|app| app.name == "Safari"), "{apps:?}");
        assert!(
            !apps
                .iter()
                .any(|app| app.name.to_lowercase().starts_with("quill")),
            "{apps:?}"
        );
    }
}
