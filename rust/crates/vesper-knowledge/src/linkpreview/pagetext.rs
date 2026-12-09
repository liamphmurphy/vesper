//! Readable page text extraction for space sources, ported from
//! `server/internal/linkpreview/pagetext.go`.

use scraper::{ElementRef, Html, Node};

use super::{Fetcher, GetOpts, MAX_TITLE, PAGE_ACCEPT, clean, valid};

/// Bounds a page read for its text (a space source).
const MAX_PAGE_TEXT_BYTES: usize = 3 << 20;

#[derive(Debug, thiserror::Error)]
pub enum PageTextError {
    #[error("the page has no readable text")]
    NoText,
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Fetch(String),
}

impl Fetcher {
    /// Reads a public page once and returns its `(title, text)`: an HTML page's
    /// visible text with block elements on their own lines, or a plain-text or
    /// Markdown page as it is.
    pub async fn page_text(&self, raw: &str) -> Result<(String, String), PageTextError> {
        if !valid(raw) {
            return Err(PageTextError::Invalid(
                "not a usable http(s) address".to_string(),
            ));
        }
        let mut jar = super::CookieJar::default();
        let (body, ct, _) = self
            .get(
                &mut jar,
                raw,
                MAX_PAGE_TEXT_BYTES,
                GetOpts {
                    accept: PAGE_ACCEPT,
                    ..Default::default()
                },
            )
            .await
            .map_err(PageTextError::Fetch)?;

        let mt = ct
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let (raw_title, text) = match mt.as_str() {
            "text/html" | "application/xhtml+xml" | "" => {
                if mt.is_empty() && !looks_html(&body) {
                    return Err(PageTextError::Invalid(
                        "the page isn't HTML or text".to_string(),
                    ));
                }
                html_text(&body)
            }
            "text/plain" | "text/markdown" | "text/x-markdown" | "text/csv"
            | "application/json" => {
                let s = std::str::from_utf8(&body)
                    .map_err(|_| PageTextError::Invalid("the page isn't UTF-8 text".to_string()))?;
                (String::new(), s.trim().to_string())
            }
            _ => {
                return Err(PageTextError::Invalid(
                    "the page isn't HTML or text".to_string(),
                ));
            }
        };

        let title = clean(&raw_title, MAX_TITLE);
        if text.trim().is_empty() {
            return Err(PageTextError::NoText);
        }
        Ok((title, text))
    }
}

fn looks_html(b: &[u8]) -> bool {
    let head_len = b.len().min(512);
    let head = String::from_utf8_lossy(&b[..head_len])
        .trim()
        .to_ascii_lowercase();
    head.starts_with("<!doctype html") || head.starts_with("<html")
}

fn is_skipped(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "style"
            | "noscript"
            | "svg"
            | "template"
            | "nav"
            | "footer"
            | "iframe"
            | "form"
            | "button"
            | "select"
            | "head"
    )
}

fn is_block(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "br"
            | "li"
            | "tr"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "section"
            | "article"
            | "header"
            | "main"
            | "blockquote"
            | "pre"
            | "table"
            | "ul"
            | "ol"
            | "dd"
            | "dt"
            | "figcaption"
    )
}

/// Walks a page's DOM for its `<title>` and visible text.
pub fn html_text(page: &[u8]) -> (String, String) {
    let s = String::from_utf8_lossy(page);
    let doc = Html::parse_document(&s);
    let mut title = String::new();
    let mut buf = String::new();

    fn find_title(el: ElementRef<'_>, out: &mut String) {
        if !out.is_empty() {
            return;
        }
        if el.value().name() == "title" {
            let t: String = el.text().collect();
            if !t.is_empty() {
                *out = t;
                return;
            }
        }
        for c in el.child_elements() {
            find_title(c, out);
        }
    }

    fn walk(el: ElementRef<'_>, buf: &mut String) {
        let name = el.value().name();
        if is_skipped(name) {
            return;
        }
        if is_block(name) && !buf.is_empty() && !buf.ends_with('\n') {
            buf.push('\n');
        }
        for child in el.children() {
            if let Node::Text(t) = child.value() {
                let collapsed = t.text.split_whitespace().collect::<Vec<_>>().join(" ");
                if !collapsed.is_empty() {
                    if !buf.is_empty() && !buf.ends_with('\n') && !buf.ends_with(' ') {
                        buf.push(' ');
                    }
                    buf.push_str(&collapsed);
                }
            } else if let Some(child_el) = ElementRef::wrap(child) {
                walk(child_el, buf);
            }
        }
        if is_block(name) && !buf.is_empty() && !buf.ends_with('\n') {
            buf.push('\n');
        }
    }

    let root = doc.root_element();
    find_title(root, &mut title);
    walk(root, &mut buf);
    (title, tidy_lines(&buf))
}

fn tidy_lines(s: &str) -> String {
    s.split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
