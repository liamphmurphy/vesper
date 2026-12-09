//! HTML document wrapping and bundled font CSS generation.
//! Ported from `server/internal/pdfrender/document.go`.

use std::fmt::Write as _;
use std::sync::LazyLock;

use regex::Regex;

/// Where the helper serves the bundled fonts from (`BundledFontSchemeHandler`).
pub(crate) const FONT_ORIGIN: &str = "vesper-pdf://fonts";

pub(crate) struct BundledFont {
    pub(crate) path: &'static str,
    pub(crate) family: &'static str,
    pub(crate) weight: u16,
    pub(crate) italic: bool,
}

pub(crate) const BUNDLED_FONTS: &[BundledFont] = &[
    BundledFont {
        path: "designs/Inter-Regular.ttf",
        family: "Inter",
        weight: 400,
        italic: false,
    },
    BundledFont {
        path: "designs/Inter-Italic.ttf",
        family: "Inter",
        weight: 400,
        italic: true,
    },
    BundledFont {
        path: "designs/Inter-Medium.ttf",
        family: "Inter",
        weight: 500,
        italic: false,
    },
    BundledFont {
        path: "designs/Inter-MediumItalic.ttf",
        family: "Inter",
        weight: 500,
        italic: true,
    },
    BundledFont {
        path: "designs/Inter-SemiBold.ttf",
        family: "Inter",
        weight: 600,
        italic: false,
    },
    BundledFont {
        path: "designs/Inter-SemiBoldItalic.ttf",
        family: "Inter",
        weight: 600,
        italic: true,
    },
    BundledFont {
        path: "designs/Inter-Bold.ttf",
        family: "Inter",
        weight: 700,
        italic: false,
    },
    BundledFont {
        path: "designs/Inter-BoldItalic.ttf",
        family: "Inter",
        weight: 700,
        italic: true,
    },
    BundledFont {
        path: "slides/LiberationSans-Regular.ttf",
        family: "Liberation Sans",
        weight: 400,
        italic: false,
    },
    BundledFont {
        path: "slides/LiberationSans-Italic.ttf",
        family: "Liberation Sans",
        weight: 400,
        italic: true,
    },
    BundledFont {
        path: "slides/LiberationSans-Bold.ttf",
        family: "Liberation Sans",
        weight: 700,
        italic: false,
    },
    BundledFont {
        path: "slides/LiberationSans-BoldItalic.ttf",
        family: "Liberation Sans",
        weight: 700,
        italic: true,
    },
    BundledFont {
        path: "slides/LiberationSerif-Regular.ttf",
        family: "Liberation Serif",
        weight: 400,
        italic: false,
    },
    BundledFont {
        path: "slides/LiberationSerif-Italic.ttf",
        family: "Liberation Serif",
        weight: 400,
        italic: true,
    },
    BundledFont {
        path: "slides/LiberationSerif-Bold.ttf",
        family: "Liberation Serif",
        weight: 700,
        italic: false,
    },
    BundledFont {
        path: "slides/LiberationSerif-BoldItalic.ttf",
        family: "Liberation Serif",
        weight: 700,
        italic: true,
    },
    BundledFont {
        path: "slides/LiberationMono-Regular.ttf",
        family: "Liberation Mono",
        weight: 400,
        italic: false,
    },
    BundledFont {
        path: "slides/LiberationMono-Italic.ttf",
        family: "Liberation Mono",
        weight: 400,
        italic: true,
    },
    BundledFont {
        path: "slides/LiberationMono-Bold.ttf",
        family: "Liberation Mono",
        weight: 700,
        italic: false,
    },
    BundledFont {
        path: "slides/LiberationMono-BoldItalic.ttf",
        family: "Liberation Mono",
        weight: 700,
        italic: true,
    },
];

/// Declares the bundled fonts and the print reset every document, header and
/// footer starts from.
pub(crate) fn base_css() -> String {
    let mut b = String::new();
    for f in BUNDLED_FONTS {
        let style = if f.italic { "italic" } else { "normal" };
        let _ = writeln!(
            b,
            "@font-face{{font-family:\"{}\";src:url(\"{}/{}\") format(\"truetype\");font-weight:{};font-style:{};font-display:block;}}",
            f.family, FONT_ORIGIN, f.path, f.weight, style
        );
    }
    b.push_str(
        "*,*::before,*::after{box-sizing:border-box;}\n\
         html,body{-webkit-print-color-adjust:exact;print-color-adjust:exact;}\n\
         body{font-family:\"Inter\",\"Liberation Sans\",system-ui,-apple-system,sans-serif;}",
    );
    b
}

#[allow(clippy::expect_used)]
static FULL_DOC_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<!doctype\s+html|<html[\s>]").expect("static regex"));
#[allow(clippy::expect_used)]
static HEAD_OPEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<head([^>]*)>").expect("static regex"));
#[allow(clippy::expect_used)]
static HTML_OPEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<html([^>]*)>").expect("static regex"));
#[allow(clippy::expect_used)]
static HEAD_CLOSE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)</head>").expect("static regex"));
#[allow(clippy::expect_used)]
static STYLE_END_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)</style").expect("static regex"));

/// Wraps a fragment in a document, or enriches a full one, with the base styles
/// first (so the document can override them) and the caller's CSS last (so it
/// overrides the document).
pub(crate) fn build_document_html(html: &str, css: &str) -> String {
    let base_tag = format!("<style data-vesper-pdf-base>\n{}\n</style>", base_css());
    let user_tag = if !css.trim().is_empty() {
        let escaped = STYLE_END_RE.replace_all(css, r"<\/style");
        format!("\n<style data-vesper-pdf-user>\n{escaped}\n</style>")
    } else {
        String::new()
    };

    if !FULL_DOC_RE.is_match(html) {
        return format!(
            "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n{base_tag}{user_tag}\n</head>\n<body>\n{html}\n</body>\n</html>"
        );
    }

    let mut out = if HEAD_OPEN_RE.is_match(html) {
        replace_first(&HEAD_OPEN_RE, html, |groups| {
            format!("<head{}>\n{base_tag}", groups.get(1).copied().unwrap_or(""))
        })
    } else if HTML_OPEN_RE.is_match(html) {
        replace_first(&HTML_OPEN_RE, html, |groups| {
            format!(
                "<html{}>\n<head><meta charset=\"utf-8\">\n{base_tag}</head>",
                groups.get(1).copied().unwrap_or("")
            )
        })
    } else {
        format!("{base_tag}\n{html}")
    };

    if !user_tag.is_empty() {
        if let Some(m) = HEAD_CLOSE_RE.find(&out) {
            let pos = m.start();
            out = format!("{}{user_tag}\n{}", &out[..pos], &out[pos..]);
        } else {
            out.push_str(&user_tag);
        }
    }
    out
}

/// Replaces only the first match; the rest of the document, including any later
/// `<head>` inside text, is left alone.
fn replace_first(re: &Regex, s: &str, repl: impl FnOnce(&[&str]) -> String) -> String {
    let Some(caps) = re.captures(s) else {
        return s.to_owned();
    };
    let Some(whole) = caps.get(0) else {
        return s.to_owned();
    };
    let groups: Vec<&str> = (0..caps.len())
        .map(|i| caps.get(i).map_or("", |m| m.as_str()))
        .collect();
    let replacement = repl(&groups);
    format!("{}{replacement}{}", &s[..whole.start()], &s[whole.end()..])
}
