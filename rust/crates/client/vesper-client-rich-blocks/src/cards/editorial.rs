//! Choose a composition only after the ordinary web and photo policy has
//! selected the photos. These hints never authorize a lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum RbGalleryLayout {
    Mosaic,
    Posters,
    Albums,
    Grid,
    Compare,
    Timeline,
    Landscape,
    Story,
}

impl RbGalleryLayout {
    pub(super) fn parse(hint: &str) -> Option<Self> {
        Some(match hint {
            "posters" | "books" => Self::Posters,
            "albums" => Self::Albums,
            "grid" => Self::Grid,
            "compare" => Self::Compare,
            "timeline" => Self::Timeline,
            "landscape" => Self::Landscape,
            "story" => Self::Story,
            "mosaic" => Self::Mosaic,
            _ => return None,
        })
    }

    pub fn infer(question: &str, title: &str) -> Self {
        let words = format!("{question} {title}").to_lowercase();
        let has = |terms: &[&str]| {
            words
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| terms.contains(&w))
        };
        if has(&["timeline", "chronological", "evolved", "evolution"]) {
            Self::Timeline
        } else if has(&["compare", "versus", "vs", "comparison"]) {
            Self::Compare
        } else if has(&["books", "films", "movies", "posters", "filmography"]) {
            Self::Posters
        } else if has(&["albums", "discography", "records"]) {
            Self::Albums
        } else if has(&["landscape", "landscapes", "panorama", "skyline"]) {
            Self::Landscape
        } else if has(&[
            "types",
            "varieties",
            "species",
            "breeds",
            "outfits",
            "dresses",
            "cast",
        ]) {
            Self::Grid
        } else if has(&["illustrated", "guide", "steps"]) {
            Self::Story
        } else {
            Self::Mosaic
        }
    }
}

#[test]
fn editorial_hints_are_optional_and_fall_back_to_context() {
    use super::parse_rb_gallery;
    let parse = |tag: &str| {
        parse_rb_gallery(format!(
            r#"{{"layout":"{tag}","items":[{{"url":"https://example.org"}}]}}"#
        ))
        .unwrap()
        .layout
    };
    assert_eq!(parse("books"), Some(RbGalleryLayout::Posters));
    assert_eq!(parse("unknown"), None);
    assert_eq!(
        RbGalleryLayout::infer("How has it evolved?", "Albums"),
        RbGalleryLayout::Timeline
    );
    assert_eq!(
        RbGalleryLayout::infer("Cover albums", ""),
        RbGalleryLayout::Albums
    );
    assert_eq!(
        RbGalleryLayout::infer("Show some photos", ""),
        RbGalleryLayout::Mosaic
    );
}
