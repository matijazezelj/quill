//! What assets/icon.js, in quill's world, tells of a page's icon.

/// More than a PNG of 32x32 pixels takes in base64.
const MAX_ICON: usize = 8 * 1024;

/// The icon in `message`, as a data: URL or empty when the page has none.
/// `shown` is the URL the web view is at: a page that's gone may still have
/// something to say, which is dropped, as is anything but a small PNG.
pub fn from_message(message: &str, shown: Option<&str>) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Message {
        origin: String,
        icon: String,
    }
    let shown = url::Url::parse(shown?).ok()?;
    let message: Message = serde_json::from_str(message).ok()?;
    (shown.origin().ascii_serialization() == message.origin && is_icon(&message.icon))
        .then_some(message.icon)
}

/// Whether this is what assets/icon.js sends: nothing, or a small PNG.
fn is_icon(icon: &str) -> bool {
    let Some(data) = icon.strip_prefix("data:image/png;base64,") else {
        return icon.is_empty();
    };
    // How every PNG starts.
    data.len() <= MAX_ICON
        && data.starts_with("iVBORw0KGgo")
        && data
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_come_from_the_page_shown() {
        let message = r#"{"cmd":"icon","origin":"https://example.com","icon":""}"#;
        let from = |shown| from_message(message, shown);
        assert_eq!(from(Some("https://example.com/a")).as_deref(), Some(""));
        for shown in ["https://example.org/", "http://example.com/", "about:blank"] {
            assert_eq!(from(Some(shown)), None, "{shown}");
        }
        assert_eq!(from(None), None);
        assert_eq!(from_message("{}", Some("https://example.com/")), None);
    }

    #[test]
    fn icons_are_small_pngs() {
        assert!(is_icon(""));
        assert!(is_icon("data:image/png;base64,iVBORw0KGgoAAAA+/w=="));
        for bad in [
            "https://example.com/icon.png",
            "data:image/svg+xml;base64,iVBORw0KGgo",
            "data:image/png;base64,PHN2Zz4=",
            "data:image/png;base64,iVBORw0KGgo\" onerror=\"x",
        ] {
            assert!(!is_icon(bad), "{bad}");
        }
        let long = format!("data:image/png;base64,iVBORw0KGgo{}", "A".repeat(MAX_ICON));
        assert!(!is_icon(&long));
    }
}
