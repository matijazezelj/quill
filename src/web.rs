//! Plain values both WebKit backends (macos.rs, linux.rs) hand to the rest of quill.

use std::cell::RefCell;
use std::rc::Rc;

/// Where a navigation would load.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    MainFrame,
    Subframe,
    NewWindow,
    Download,
}

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Allow,
    Refuse,
    /// Allowed only if WebKit can't show the response, so it becomes a download.
    DownloadOnly,
}

/// The HTTP response a tab's main frame last showed.
#[derive(Debug)]
pub struct PageHeaders {
    pub url: String,
    pub status: isize,
    pub headers: Vec<(String, String)>,
}

/// Empty when the last page shown didn't come over HTTP.
pub type HeadersSlot = Rc<RefCell<Option<PageHeaders>>>;

/// The URLs the page a tab's main frame last showed went through, the shown
/// one last; empty until a page is shown.
pub type RedirectsSlot = Rc<RefCell<Vec<String>>>;

/// One certificate of a page's chain.
#[derive(Debug)]
pub struct Certificate {
    pub subject: String,
    /// Unix seconds.
    pub not_before: Option<f64>,
    pub not_after: Option<f64>,
    /// Issued by itself: a root, or a self-signed leaf.
    pub self_issued: bool,
}

/// The certificates WebKit checked for the page a tab shows.
#[derive(Debug)]
pub struct PageTrust {
    /// WebKit's verdict; `None` when it left no result to read.
    pub trusted: Option<bool>,
    /// Every resource of the page came over https; `None` while loading,
    /// when WebKit already reports on the page being loaded.
    pub only_secure_content: Option<bool>,
    /// Leaf first, then each issuer up to the anchor.
    pub chain: Vec<Certificate>,
    /// The leaf's subjectAltName DNS names.
    pub dns_names: Vec<String>,
}
