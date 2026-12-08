//! Port of `server/internal/runs/library.go`: the Library keeps a person's
//! assistant-chat keepsakes for good: every image a persona generates is added
//! when its reply is stored, and an SVG diagram when the person saves it.

use quick_xml::XmlVersion;
use quick_xml::events::Event;
use quick_xml::reader::Reader;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use vesper_core::error::AppError;

/// Matches `library_items.title`.
pub const MAX_LIBRARY_TITLE_RUNES: usize = 300;

/// Caps one saved SVG; diagrams are text, so far smaller than the image limit.
pub const MAX_LIBRARY_DIAGRAM_BYTES: usize = 1 << 20;

const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";

/// Names a generated image after the chat it came from, so it stays
/// recognisable after the chat is gone.
pub fn library_image_title(chat_title: &str) -> String {
    library_title(chat_title, "Generated image")
}

/// Names a saved diagram the same way.
pub fn library_diagram_title(chat_title: &str) -> String {
    library_title(chat_title, "Diagram")
}

/// The bytes to store for an SVG source. Only the root element is checked: the
/// Library shows SVGs through `<img>`, and serves them sandboxed, so what's
/// inside can't run.
pub fn check_library_diagram(source: &str) -> Result<Vec<u8>, AppError> {
    let svg = source.trim().as_bytes().to_vec();
    if svg.is_empty() {
        return Err(AppError::invalid("svg", "required"));
    }
    if svg.len() > MAX_LIBRARY_DIAGRAM_BYTES {
        return Err(AppError::invalid("svg", "over the 1 MiB limit"));
    }
    if !is_svg_document(&svg) {
        return Err(AppError::invalid("svg", "not an SVG document"));
    }
    Ok(svg)
}

/// Whether the first element is an `<svg>` in SVG's namespace. Only the root
/// is checked, for the reason [`check_library_diagram`] gives. Like Go's
/// `RawToken`, the tokens before the root aren't checked against each other;
/// a syntax error before it is "no".
pub fn is_svg_document(svg: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(svg) else {
        return false;
    };
    let mut reader = Reader::from_str(text);
    loop {
        let Ok(event) = reader.read_event() else {
            return false;
        };
        match event {
            Event::Eof => return false,
            Event::Start(e) | Event::Empty(e) => {
                if e.local_name().as_ref() != "svg" {
                    return false;
                }
                // Go doesn't refuse a repeated attribute here.
                for a in e.attributes().with_checks(false) {
                    let Ok(a) = a else {
                        return false;
                    };
                    let Ok(value) = a.normalized_value(XmlVersion::Implicit1_0) else {
                        return false;
                    };
                    // A default xmlns of SVG's, without which an <img> can't
                    // draw the document.
                    if a.key.as_ref() == "xmlns" && value == SVG_NAMESPACE {
                        return true;
                    }
                }
                return false;
            }
            Event::GeneralRef(r) => {
                // Only character references and the five predefined entities
                // expand, as with Go's strict decoder and no Entity map.
                let known = match r.resolve_char_ref() {
                    Ok(Some(_)) => true,
                    Ok(None) => ["lt", "gt", "amp", "apos", "quot"].contains(&r.as_ref()),
                    Err(_) => false,
                };
                if !known {
                    return false;
                }
            }
            _ => {}
        }
    }
}

/// The object key for a person's diagram, the same for the same content.
pub fn library_diagram_key(ws: Uuid, user: Uuid, svg: &[u8]) -> String {
    format!(
        "library-diagrams/{ws}/{user}/{}",
        hex::encode(Sha256::digest(svg))
    )
}

fn library_title(chat_title: &str, fallback: &str) -> String {
    let t = chat_title.trim();
    if t.is_empty() {
        return fallback.to_owned();
    }
    t.chars().take(MAX_LIBRARY_TITLE_RUNES).collect()
}

#[cfg(test)]
#[path = "library_tests.rs"]
mod tests;
