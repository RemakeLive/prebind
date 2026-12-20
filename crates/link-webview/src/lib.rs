#![forbid(unsafe_code)]
//! Typed SDK for a local WebView rendered by a pinned child process.

use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::Duration;

use link::{data, library, Result, Runtime};

pub const MAX_HTML_BYTES: usize = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(12);

#[data]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowOptions {
    pub title: String,
    pub width: u32,
    pub height: u32,
}

impl WindowOptions {
    /// Validate reasonable window dimensions and a short native window title.
    pub fn validate(&self) -> Result<()> {
        if !(160..=3840).contains(&self.width)
            || !(120..=2160).contains(&self.height)
            || self.title.trim().is_empty()
            || self.title.len() > 256
            || self.title.chars().any(char::is_control)
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid window options",
            ));
        }
        Ok(())
    }
}

#[data]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowId {
    pub value: u64,
}

#[data]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub pid: u32,
    pub revision: u64,
    pub replies: u64,
    pub closed: bool,
}

#[library(name = "webview", version = 1)]
pub trait Desktop {
    fn open(&mut self, options: WindowOptions) -> Result<WindowId>;
    fn render(&mut self, id: WindowId, html: String, revision: u64) -> Result<Snapshot>;
    fn status(&mut self, id: WindowId) -> Result<Snapshot>;
    fn close(&mut self, id: WindowId) -> Result<()>;
}

pub struct WebViewBuilder(WindowOptions);

impl WebViewBuilder {
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.0.title = title.into();
        self
    }

    pub fn size(mut self, width: u32, height: u32) -> Self {
        self.0.width = width;
        self.0.height = height;
        self
    }

    /// Launch an explicitly trusted provider and open its only window.
    pub fn build(self, path: &Path, pin: &str) -> Result<WebView> {
        self.0.validate()?;
        self.open(Runtime::spawn(path, pin, TIMEOUT)?)
    }

    fn open(self, runtime: Runtime) -> Result<WebView> {
        let mut api = DesktopClient::resolve(runtime)?;
        let id = api.open(self.0)?;
        Ok(WebView {
            api,
            id,
            revision: 0,
        })
    }
}

/// Controls one window and owns the lifetime of its provider process.
pub struct WebView {
    api: DesktopClient,
    id: WindowId,
    revision: u64,
}

impl WebView {
    pub fn builder() -> WebViewBuilder {
        WebViewBuilder(WindowOptions {
            title: "Link Console".into(),
            width: 820,
            height: 540,
        })
    }

    /// Render trusted local HTML and wait for this revision's page acknowledgement.
    pub fn render(&mut self, html: String) -> Result<Snapshot> {
        validate_html(&html)?;
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| io::Error::other("revision exhausted"))?;
        let result = self.api.render(self.id.clone(), html, self.revision)?;
        if result.revision != self.revision || result.closed {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "provider did not acknowledge the requested revision",
            ));
        }
        Ok(result)
    }

    pub fn status(&mut self) -> Result<Snapshot> {
        self.api.status(self.id.clone())
    }

    pub fn close(&mut self) -> Result<()> {
        self.api.close(self.id.clone())
    }
}

pub fn validate_html(html: &str) -> Result<()> {
    if html.trim().is_empty() || html.len() > MAX_HTML_BYTES || html.contains('\0') {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "HTML must be nonempty, without NULs, and at most 256 KiB",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        revision: u64,
        closed: bool,
    }

    impl Desktop for Fake {
        fn open(&mut self, options: WindowOptions) -> Result<WindowId> {
            options.validate()?;
            assert_eq!(options.title, "Test");
            assert_eq!((options.width, options.height), (900, 600));
            Ok(WindowId { value: 42 })
        }
        fn render(&mut self, id: WindowId, html: String, revision: u64) -> Result<Snapshot> {
            validate_html(&html)?;
            self.revision = revision;
            self.status(id)
        }
        fn status(&mut self, id: WindowId) -> Result<Snapshot> {
            assert_eq!(id.value, 42);
            Ok(Snapshot {
                pid: 1,
                revision: self.revision,
                replies: 0,
                closed: self.closed,
            })
        }
        fn close(&mut self, id: WindowId) -> Result<()> {
            assert_eq!(id.value, 42);
            self.closed = true;
            Ok(())
        }
    }

    #[test]
    fn rejects_invalid_options_before_spawn() {
        let result = WebView::builder()
            .size(0, 500)
            .build(Path::new("missing"), "");
        assert!(matches!(result, Err(e) if e.kind() == ErrorKind::InvalidInput));
    }

    #[test]
    fn hides_identity_and_increments_revision_only_for_valid_html() {
        let mut webview = WebView::builder()
            .title("Test")
            .size(900, 600)
            .open(Runtime::local(DesktopService(Fake::default())))
            .unwrap();
        assert!(webview.render("".into()).is_err());
        assert_eq!(webview.render("<h1>Test</h1>".into()).unwrap().revision, 1);
        assert_eq!(webview.render("<h1>New</h1>".into()).unwrap().revision, 2);
        webview.close().unwrap();
        assert!(webview.status().unwrap().closed);
    }
}
