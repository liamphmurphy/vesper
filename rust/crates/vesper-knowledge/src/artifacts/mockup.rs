//! Port of `server/internal/artifacts/mockup.go`.
//!
//! XML is read with the in-crate [`super::xmltok`] decoder, which mirrors the
//! parts of Go's `encoding/xml` these checks depend on. Syntax-error message
//! text after "isn't well-formed SVG:" therefore differs from Go's.

use std::sync::LazyLock;

use regex::Regex;
use vesper_core::error::AppError;

use super::MAX_MARKDOWN_BYTES;
use super::xmltok::{Decoder, Token};

/// How mockup versions are stored: SVG source in `body_md`.
pub const MOCKUP_CONTENT_TYPE: &str = "image/svg+xml";

/// Mockup review states.
pub const REVIEW_PENDING: &str = "pending";
pub const REVIEW_APPROVED: &str = "approved";
pub const REVIEW_CHANGES_REQUESTED: &str = "changes_requested";

/// Whether an upload is an SVG file.
pub fn is_svg(name: &str, content_type: &str) -> bool {
    let ct = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    ext_of_name(name).eq_ignore_ascii_case(".svg") || ct == MOCKUP_CONTENT_TYPE
}

fn ext_of_name(name: &str) -> &str {
    name.rfind('.').map_or("", |i| &name[i..])
}

const FORBIDDEN_SVG_ELEMENTS: &[&str] = &["script", "foreignobject", "iframe", "object", "embed"];

macro_rules! re {
    ($name:ident, $pat:expr) => {
        #[allow(clippy::expect_used)]
        static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($pat).expect(concat!(stringify!($name), " pattern")));
    };
}

re!(SAFE_IMAGE_HREF, r"(?i)^data:image/(png|jpeg|gif|webp)[;,]");
re!(
    UNSAFE_CSS,
    r#"(?i)@import|url\([\t\n\f\r ]*['"]?[\t\n\f\r ]*[^#'"\t\n\f\r )]|expression\(|javascript:"#
);
// Any url( in an attribute must point at a local #id.
re!(
    EXTERNAL_URL,
    r#"(?i)url\([\t\n\f\r ]*['"]?[\t\n\f\r ]*[^#'"\t\n\f\r )]"#
);
// Scriptable URLs anywhere, e.g. <animate attributeName="href" values="javascript:…">.
re!(
    SCRIPT_URL,
    r"(?i)(j[\t\n\f\r ]*a[\t\n\f\r ]*v[\t\n\f\r ]*a|v[\t\n\f\r ]*b)[\t\n\f\r ]*s[\t\n\f\r ]*c[\t\n\f\r ]*r[\t\n\f\r ]*i[\t\n\f\r ]*p[\t\n\f\r ]*t[\t\n\f\r ]*:"
);

const XHTML_NS: &str = "http://www.w3.org/1999/xhtml";
const MATHML_NS: &str = "http://www.w3.org/1998/Math/MathML";

fn bad(msg: impl Into<String>) -> AppError {
    AppError::invalid("svg", msg)
}

/// Checks that `body` is a self-contained SVG document: an svg root, no
/// script or embedded foreign content, no event handlers, no external or
/// scriptable references, and no DOCTYPE or entity declarations.
pub fn valid_svg(body: &str) -> Result<(), AppError> {
    if body.len() > MAX_MARKDOWN_BYTES {
        return Err(AppError::invalid("body_md", "is limited to 2 MB"));
    }
    let mut dec = Decoder::strict(body);
    let (mut seen_root, mut in_style) = (false, false);
    loop {
        let tok = match dec.token() {
            Ok(Some(t)) => t,
            Ok(None) => break,
            Err(e) => return Err(bad(format!("isn't well-formed SVG: {e}"))),
        };
        match tok {
            Token::Directive => {
                return Err(bad("can't contain a DOCTYPE or entity declaration"));
            }
            Token::ProcInst { target } => {
                // <?xml ...?> is fine; anything else (stylesheets) is not.
                if !target.eq_ignore_ascii_case("xml") {
                    return Err(bad("can't contain processing instructions"));
                }
            }
            Token::CharData(t) => {
                if in_style && (UNSAFE_CSS.is_match(&t) || t.contains('\\')) {
                    return Err(bad("<style> can't import or load external resources"));
                }
            }
            Token::End { name } => {
                if name.local.eq_ignore_ascii_case("style") {
                    in_style = false;
                }
            }
            Token::Start { name, attrs } => {
                let lname = name.local.to_lowercase();
                if in_style {
                    return Err(bad("<style> can only contain text"));
                }
                in_style = lname == "style";
                if name.space == XHTML_NS || name.space == MATHML_NS {
                    return Err(bad(format!(
                        "<{}> isn't an SVG element; HTML and MathML aren't allowed in mockups",
                        name.local
                    )));
                }
                if !seen_root {
                    seen_root = true;
                    if lname != "svg" {
                        return Err(bad("the root element must be <svg>"));
                    }
                }
                if FORBIDDEN_SVG_ELEMENTS.contains(&lname.as_str()) {
                    return Err(bad(format!("<{}> isn't allowed in mockups", name.local)));
                }
                for a in &attrs {
                    check_attr(&a.name.local, &a.value)?;
                }
            }
            Token::Comment => {}
        }
    }
    if !seen_root {
        return Err(bad("must contain an <svg> element"));
    }
    Ok(())
}

fn check_attr(name: &str, value: &str) -> Result<(), AppError> {
    let local = name.to_lowercase();
    if SCRIPT_URL.is_match(value) {
        return Err(bad("scriptable URLs aren't allowed"));
    }
    if local == "attributename" && value.trim().to_lowercase().ends_with("href") {
        return Err(bad("animating references isn't allowed"));
    }
    if local.starts_with("on") {
        return Err(bad(format!(
            "event handler attributes like {name} aren't allowed"
        )));
    }
    if EXTERNAL_URL.is_match(value) {
        return Err(bad("url() may only point at a #id"));
    }
    if local == "style" && (UNSAFE_CSS.is_match(value) || value.contains('\\')) {
        return Err(bad(
            "style attributes can't import or load external resources",
        ));
    }
    if (local == "src" || local == "action" || local == "formaction")
        && !value.trim().starts_with('#')
    {
        return Err(bad(format!("{name} attributes aren't allowed")));
    }
    if local == "href" {
        let v = value.trim();
        if !v.starts_with('#') && !SAFE_IMAGE_HREF.is_match(v) {
            return Err(bad(
                "references must be #ids or data:image/png|jpeg|gif|webp URIs; external and scriptable URLs aren't allowed",
            ));
        }
    }
    Ok(())
}

/// Gathers the visible text of an SVG (text, tspan, title, desc) for search.
pub fn svg_text(body: &str) -> String {
    let mut dec = Decoder::lenient(body);
    let mut b = String::new();
    let mut depth = 0usize; // nesting inside a text-bearing element
    while let Ok(Some(tok)) = dec.token() {
        match tok {
            Token::Start { name, .. } => {
                if is_text_element(&name.local) {
                    depth += 1;
                }
            }
            Token::End { name } => {
                if is_text_element(&name.local) {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        b.push('\n');
                    }
                }
            }
            Token::CharData(t) if depth > 0 => {
                let s = t.trim();
                if !s.is_empty() {
                    b.push_str(s);
                    b.push(' ');
                }
            }
            _ => {}
        }
    }
    b.trim().to_owned()
}

fn is_text_element(local: &str) -> bool {
    matches!(
        local.to_lowercase().as_str(),
        "text" | "tspan" | "title" | "desc"
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const WIREFRAME: &str = r##"<?xml version="1.0"?>
<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="400" height="300" viewBox="0 0 400 300">
  <title>Checkout</title>
  <defs><rect id="btn" width="80" height="24"/></defs>
  <rect x="10" y="10" width="380" height="280" fill="#fff" stroke="#000" style="fill:#fff"/>
  <use href="#btn" x="20" y="250"/>
  <image xlink:href="data:image/png;base64,AAAA" width="10" height="10"/>
  <text x="20" y="40">Pay <tspan>zorblax</tspan></text>
</svg>"##;

    const INKSCAPE: &str = r##"<?xml version="1.0" encoding="UTF-8" standalone="no"?>
<svg xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:cc="http://creativecommons.org/ns#"
  xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:svg="http://www.w3.org/2000/svg"
  xmlns="http://www.w3.org/2000/svg" xmlns:sodipodi="http://sodipodi.sourceforge.net/DTD/sodipodi-0.dtd"
  xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape" width="100" height="50" inkscape:version="1.2">
  <sodipodi:namedview id="base" pagecolor="#ffffff" inkscape:zoom="1"/>
  <metadata><rdf:RDF><cc:Work rdf:about=""><dc:format>image/svg+xml</dc:format></cc:Work></rdf:RDF></metadata>
  <defs><linearGradient id="grad"/></defs>
  <svg:rect id="r" width="100" height="50" style="fill:url(#grad);stroke:#000" inkscape:label="box"/>
</svg>"##;

    #[test]
    fn valid_svg_cases() {
        let ns = r#"xmlns="http://www.w3.org/2000/svg""#;
        let svg = |inner: &str| format!("<svg {ns}>{inner}</svg>");
        let cases: Vec<(&str, String, bool)> = vec![
            ("wireframe", WIREFRAME.into(), true),
            ("minimal", format!("<svg {ns}/>"), true),
            ("script", svg("<script>alert(1)</script>"), false),
            (
                "onload attribute",
                format!(r#"<svg {ns} onload="alert(1)"/>"#),
                false,
            ),
            ("onclick on child", svg(r#"<rect onclick="x()"/>"#), false),
            (
                "foreignObject",
                svg("<foreignObject><div/></foreignObject>"),
                false,
            ),
            ("iframe", svg("<iframe/>"), false),
            (
                "javascript href",
                svg(r#"<a href="javascript:alert(1)"><rect/></a>"#),
                false,
            ),
            (
                "javascript xlink href",
                format!(
                    r#"<svg {ns} xmlns:xlink="http://www.w3.org/1999/xlink"><a xlink:href="javascript:alert(1)"><rect/></a></svg>"#
                ),
                false,
            ),
            (
                "external href",
                svg(r#"<image href="https://evil.example/x.png"/>"#),
                false,
            ),
            (
                "svg data href",
                svg(r#"<image href="data:image/svg+xml;base64,AAAA"/>"#),
                false,
            ),
            (
                "css import",
                svg("<style>@import url(https://evil.example/a.css);</style>"),
                false,
            ),
            (
                "css external url",
                svg(r#"<rect style="fill:url(https://evil.example/p)"/>"#),
                false,
            ),
            (
                "doctype",
                format!(r#"<!DOCTYPE svg [<!ENTITY x "y">]><svg {ns}/>"#),
                false,
            ),
            ("non-svg root", "<html><body/></html>".into(), false),
            ("not xml", "just words".into(), false),
            ("malformed", "<svg><rect></svg>".into(), false),
            (
                "animated href",
                svg(r##"<a><animate attributeName="href" values="#a"/><rect/></a>"##),
                false,
            ),
            (
                "set javascript",
                svg("<a><set attributeName=\"xlink:href\" to=\"java\tscript:alert(1)\"/></a>"),
                false,
            ),
            (
                "javascript in values",
                svg(r#"<rect><animate attributeName="fill" values="javascript:alert(1)"/></rect>"#),
                false,
            ),
            (
                "style child resets",
                svg("<style><a/>@import url(https://e/x.css)</style>"),
                false,
            ),
            (
                "css escaped url",
                svg(r"<style>rect{fill:u\72l(https://e/p)}</style>"),
                false,
            ),
            (
                "css escaped import",
                svg(r#"<style>@\69mport "https://e/x.css";</style>"#),
                false,
            ),
            (
                "style attr escape",
                svg(r#"<rect style="fill:u\72l(https://e/p)"/>"#),
                false,
            ),
            (
                "fill external url",
                svg(r#"<rect fill="url(https://e/p)"/>"#),
                false,
            ),
            (
                "filter external url",
                svg(r#"<rect filter="url('https://e/f.svg#x')"/>"#),
                false,
            ),
            (
                "xhtml img",
                svg(r#"<h:img xmlns:h="http://www.w3.org/1999/xhtml" src="https://e"/>"#),
                false,
            ),
            (
                "xhtml form",
                svg(r#"<h:form xmlns:h="http://www.w3.org/1999/xhtml" action="https://e"/>"#),
                false,
            ),
            (
                "mathml",
                svg(r#"<m:math xmlns:m="http://www.w3.org/1998/Math/MathML"/>"#),
                false,
            ),
            ("src attribute", svg(r#"<rect src="https://e"/>"#), false),
            (
                "fill local url",
                svg(r##"<defs><linearGradient id="grad"/></defs><rect fill="url(#grad)"/>"##),
                true,
            ),
            ("inkscape export", INKSCAPE.into(), true),
            (
                "animate fill ok",
                svg(r#"<rect><animate attributeName="fill" values="red;blue" dur="1s"/></rect>"#),
                true,
            ),
        ];
        for (name, doc, ok) in cases {
            let r = valid_svg(&doc);
            assert_eq!(r.is_ok(), ok, "{name}: {r:?}");
        }
        let got = svg_text(WIREFRAME);
        assert!(
            got.contains("Checkout") && got.contains("Pay zorblax"),
            "{got}"
        );
    }

    #[test]
    fn svg_file_detection() {
        assert!(is_svg("a.SVG", ""));
        assert!(is_svg("a", "image/svg+xml; charset=utf-8"));
        assert!(!is_svg("a.png", "image/png"));
    }
}
