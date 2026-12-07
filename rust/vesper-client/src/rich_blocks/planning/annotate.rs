//! `annotate`: pins and boxes on a Library image or attachment.

use super::json;
use crate::rich_blocks::RbError;

/// A mark as written. The Swift `ChatAnnotateMark` initializer clamps it to the image (x and y
/// to 0–1, a box clipped to the edge, half a box made a pin), so clamping here as well would
/// change the result: a box at x = 1 clips to width 0, which a second pass turns into a pin.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbAnnotateMark {
    pub x: f64,
    pub y: f64,
    pub w: Option<f64>,
    pub h: Option<f64>,
    pub label: Option<String>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbAnnotate {
    pub title: Option<String>,
    /// The Library item or attachment id as written.
    pub image: String,
    pub marks: Vec<RbAnnotateMark>,
}

#[uniffi::export]
pub fn parse_rb_annotate(source: String) -> Result<RbAnnotate, RbError> {
    let obj = json::object(&source, "annotate")?;
    let Some(image) = json::string(&obj, &["image", "imageId", "src"]) else {
        return Err(RbError::invalid(
            "An annotate block needs an image (a Library item or attachment id).",
        ));
    };
    let raw = json::objects(&obj, &["marks"]);
    if raw.is_empty() {
        return Err(RbError::invalid("An annotate block needs a marks list."));
    }
    let marks: Vec<RbAnnotateMark> = raw
        .into_iter()
        .filter_map(|entry| {
            Some(RbAnnotateMark {
                x: json::number(entry, &["x"])?,
                y: json::number(entry, &["y"])?,
                note: json::string(entry, &["note", "text"])?,
                w: json::number(entry, &["w", "width"]),
                h: json::number(entry, &["h", "height"]),
                label: json::string(entry, &["label"]),
            })
        })
        .collect();
    if marks.is_empty() {
        return Err(RbError::invalid("Each mark needs x, y and a note."));
    }
    Ok(RbAnnotate {
        title: super::title(&obj),
        image,
        marks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> Result<RbAnnotate, String> {
        parse_rb_annotate(source.to_string()).map_err(|e| e.to_string())
    }

    #[test]
    fn parses_playbook_example() {
        let spec = parse(r#"{"title":"Sidebar review","image":"<library-or-attachment-id>","marks":[{"x":0.12,"y":0.31,"note":"This row is 2 pt taller than the others."},{"x":0.42,"y":0.06,"w":0.3,"h":0.07,"note":"The title wraps below 1280 pt wide."},{"x":0.88,"y":0.9,"label":"!","note":"The badge loses contrast in dark mode."}]}"#).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Sidebar review"));
        assert_eq!(spec.image, "<library-or-attachment-id>");
        assert_eq!(spec.marks.len(), 3);
        assert_eq!((spec.marks[0].w, spec.marks[0].h), (None, None));
        assert_eq!((spec.marks[1].w, spec.marks[1].h), (Some(0.3), Some(0.07)));
        assert_eq!(spec.marks[2].label.as_deref(), Some("!"));
        assert_eq!(
            spec.marks[0].note,
            "This row is 2 pt taller than the others."
        );
    }

    #[test]
    fn passes_marks_through_unclamped_for_the_spec_to_clamp() {
        let id = "3F2504E0-4F89-11D3-9A0C-0305E82C3301";
        let spec = parse(&format!(r#"{{"imageId":"{id}","marks":[{{"x":1.4,"y":-0.2,"note":"off the edge"}},{{"x":0.9,"y":0.95,"width":0.3,"height":0.2,"text":"box past the edge"}},{{"x":"0.5","y":0.5,"w":0.2,"note":"half a box is a pin"}},{{"x":0.1,"y":0.1}}]}}"#)).unwrap();
        assert_eq!(spec.image, id);
        assert_eq!(spec.marks.len(), 3);
        assert_eq!((spec.marks[0].x, spec.marks[0].y), (1.4, -0.2));
        assert_eq!((spec.marks[1].w, spec.marks[1].h), (Some(0.3), Some(0.2)));
        assert_eq!(spec.marks[1].note, "box past the edge");
        assert_eq!(spec.marks[2].x, 0.5);
        assert_eq!((spec.marks[2].w, spec.marks[2].h), (Some(0.2), None));
    }

    #[test]
    fn errors() {
        assert_eq!(
            parse(r#"{"marks":[{"x":0,"y":0,"note":"n"}]}"#).unwrap_err(),
            "An annotate block needs an image (a Library item or attachment id)."
        );
        assert_eq!(
            parse(r#"{"image":"x"}"#).unwrap_err(),
            "An annotate block needs a marks list."
        );
        assert_eq!(
            parse(r#"{"image":"x","marks":[{"x":0.1,"y":0.1}]}"#).unwrap_err(),
            "Each mark needs x, y and a note."
        );
    }
}
