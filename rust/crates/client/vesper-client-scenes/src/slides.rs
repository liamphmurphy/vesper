//! Portable Slides client core: deck schema, built-in themes, preset shape geometry,
//! arrange/snap/group transforms, display-list text & slide layout, review diff & 3-way merge,
//! and PowerPoint `.pptx` OpenXML generation.
//!
//! Every exported UniFFI type and function is prefixed with `Sl*` / `sl_*` to prevent
//! collisions with other modules in `vesper-client`.

pub mod geometry;
pub mod layout;
pub mod schema;

use std::collections::{HashMap, HashSet};

pub use geometry::{SlAlignOp, SlBox, SlPathSeg, SlShapeGeom, SlSnapResult, SlZOrder};
pub use layout::{
    SlAssetBytes, SlDeckReviewChange, SlDrawOp, SlLaidSlide, SlMeasuredWidth, SlPptxEntry,
    SlReviewChange, SlReviewChangeKind, SlReviewDecision, SlReviewDecisionEntry, SlRotation,
    SlTextLayoutResult,
};
pub use schema::{
    SlAsset, SlBackground, SlContrastIssue, SlCrop, SlDash, SlDeck, SlDeckSize, SlElement, SlError,
    SlFill, SlFontSlot, SlFrame, SlGradient, SlGradientLine, SlGroupElement, SlImageElement,
    SlLayoutKind, SlLineElement, SlParagraph, SlResolvedPaint, SlRgba, SlRun, SlShapeElement,
    SlShapeKind, SlSlide, SlTextBox, SlTextElement, SlTheme, SlThemeColorKey, SlThemeColors,
    SlThemeFonts,
};

use schema::{
    Slide, SlideDeck, SlideElement, SlideFill, SlideGroupElement, SlideParagraph, SlideTextBox,
};

/// Result of duplicating or ungrouping elements (typed elements + resulting IDs).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SlElementsWithIds {
    pub elements: Vec<SlElement>,
    pub ids: Vec<String>,
}

/// Result of grouping elements (typed elements + new group ID).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SlGroupResult {
    pub elements: Vec<SlElement>,
    pub group_id: String,
}

// MARK: - Schema UniFFI Exports

#[uniffi::export]
pub fn sl_theme_order() -> Vec<String> {
    schema::THEME_ORDER
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

#[uniffi::export]
pub fn sl_built_in_themes() -> HashMap<String, SlTheme> {
    schema::built_in_themes()
}

#[uniffi::export]
pub fn sl_new_id(prefix: String) -> String {
    schema::new_id(&prefix)
}

#[uniffi::export]
pub fn sl_parse_deck(json: String) -> Result<SlDeck, SlError> {
    let deck = schema::parse_deck(&json)?;
    Ok(deck.into())
}

#[uniffi::export]
pub fn sl_encode_deck(deck: SlDeck) -> Result<String, SlError> {
    let raw: SlideDeck = deck.into();
    let encoded = schema::encode_deck(&raw)?;
    let canonical = schema::parse_deck(&encoded)?;
    schema::encode_deck(&canonical)
}

#[uniffi::export]
pub fn sl_resolve_color(
    theme: SlTheme,
    color_ref: Option<String>,
    fallback: SlThemeColorKey,
) -> String {
    schema::resolve_color(&theme, color_ref.as_deref(), fallback)
}

#[uniffi::export]
pub fn sl_resolve_paint(
    theme: SlTheme,
    fill: Option<SlFill>,
    fallback: SlThemeColorKey,
) -> SlResolvedPaint {
    let converted = fill.map(SlideFill::from);
    schema::resolve_paint(&theme, converted.as_ref(), fallback)
}

#[uniffi::export]
pub fn sl_slot_of(theme: SlTheme, font: Option<String>) -> SlFontSlot {
    schema::slot_of(&theme, font.as_deref())
}

#[uniffi::export]
pub fn sl_gradient_line(angle: f64, x: f64, y: f64, w: f64, h: f64) -> SlGradientLine {
    schema::gradient_line(angle, x, y, w, h)
}

#[uniffi::export(default(title = ""))]
pub fn sl_placeholders(layout: SlLayoutKind, title: String) -> Vec<SlElement> {
    schema::placeholders(layout, &title)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn sl_new_slide(layout: SlLayoutKind) -> SlSlide {
    schema::new_slide(layout).into()
}

#[uniffi::export]
pub fn sl_relayout(slide: SlSlide, layout: SlLayoutKind) -> SlSlide {
    let s: Slide = slide.into();
    schema::relayout(&s, layout).into()
}

#[uniffi::export]
pub fn sl_slide_title(slide: SlSlide) -> String {
    let s: Slide = slide.into();
    schema::slide_title(&s)
}

#[uniffi::export]
pub fn sl_contrast_ratio(a: String, b: String) -> f64 {
    schema::contrast_ratio(&a, &b)
}

#[uniffi::export]
pub fn sl_contrast_issues(theme: SlTheme) -> Vec<SlContrastIssue> {
    schema::contrast_issues(&theme)
}

#[uniffi::export]
pub fn sl_parse_hex_rgba(hex: String) -> SlRgba {
    schema::parse_hex_rgba(&hex)
}

// MARK: - Geometry & Arrange UniFFI Exports

#[uniffi::export(default(radius = 24.0))]
pub fn sl_shape_geometry(shape: SlShapeKind, frame: SlFrame, radius: f64) -> SlShapeGeom {
    geometry::shape_geometry(shape, frame, radius)
}

#[uniffi::export]
pub fn sl_svg_path(segs: Vec<SlPathSeg>) -> String {
    geometry::svg_path(&segs)
}

#[uniffi::export]
pub fn sl_line_height(paragraph: SlParagraph) -> f64 {
    let p: SlideParagraph = paragraph.into();
    geometry::line_height(&p)
}

#[uniffi::export]
pub fn sl_text_frame(element: SlElement) -> SlFrame {
    let el: SlideElement = element.into();
    geometry::text_frame(&el)
}

#[uniffi::export]
pub fn sl_image_source(
    frame: SlFrame,
    crop: Option<SlCrop>,
    asset_w: i64,
    asset_h: i64,
) -> SlFrame {
    geometry::image_source(frame, crop, asset_w, asset_h)
}

#[uniffi::export]
pub fn sl_box_of(frame: SlFrame) -> SlBox {
    geometry::box_of(frame)
}

#[uniffi::export]
pub fn sl_union_box(frames: Vec<SlFrame>) -> Option<SlBox> {
    geometry::union_box(&frames)
}

#[uniffi::export]
pub fn sl_reorder(elements: Vec<SlElement>, ids: Vec<String>, op: SlZOrder) -> Vec<SlElement> {
    let els: Vec<SlideElement> = elements.into_iter().map(Into::into).collect();
    let id_set: HashSet<String> = ids.into_iter().collect();
    geometry::reorder(&els, &id_set, op)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn sl_duplicate(elements: Vec<SlElement>, ids: Vec<String>, offset: f64) -> SlElementsWithIds {
    let els: Vec<SlideElement> = elements.into_iter().map(Into::into).collect();
    let id_set: HashSet<String> = ids.into_iter().collect();
    let (out, new_ids) = geometry::duplicate(&els, &id_set, offset);
    SlElementsWithIds {
        elements: out.into_iter().map(Into::into).collect(),
        ids: new_ids,
    }
}

#[uniffi::export]
pub fn sl_align_frames(
    frames: HashMap<String, SlFrame>,
    op: SlAlignOp,
    target: SlBox,
) -> HashMap<String, SlFrame> {
    geometry::align_frames(&frames, op, target)
}

#[uniffi::export]
pub fn sl_distribute_frames(
    frames: HashMap<String, SlFrame>,
    horizontal: bool,
) -> HashMap<String, SlFrame> {
    geometry::distribute_frames(&frames, horizontal)
}

#[uniffi::export]
pub fn sl_snap_move(
    target_box: SlBox,
    slide_width: f64,
    slide_height: f64,
    others: Vec<SlFrame>,
    threshold: f64,
) -> SlSnapResult {
    geometry::snap_move(target_box, slide_width, slide_height, &others, threshold)
}

#[uniffi::export]
pub fn sl_fit_group(group: SlGroupElement) -> SlGroupElement {
    let g: SlideGroupElement = group.into();
    geometry::fit_group(&g).into()
}

#[uniffi::export]
pub fn sl_with_frame(element: SlElement, frame: SlFrame) -> SlElement {
    let el: SlideElement = element.into();
    geometry::with_frame(&el, frame).into()
}

#[uniffi::export]
pub fn sl_group_elements(elements: Vec<SlElement>, ids: Vec<String>) -> Option<SlGroupResult> {
    let els: Vec<SlideElement> = elements.into_iter().map(Into::into).collect();
    let id_set: HashSet<String> = ids.into_iter().collect();
    let (out, group_id) = geometry::group_elements(&els, &id_set)?;
    Some(SlGroupResult {
        elements: out.into_iter().map(Into::into).collect(),
        group_id,
    })
}

#[uniffi::export]
pub fn sl_ungroup_elements(elements: Vec<SlElement>, ids: Vec<String>) -> SlElementsWithIds {
    let els: Vec<SlideElement> = elements.into_iter().map(Into::into).collect();
    let id_set: HashSet<String> = ids.into_iter().collect();
    let (out, freed) = geometry::ungroup_elements(&els, &id_set);
    SlElementsWithIds {
        elements: out.into_iter().map(Into::into).collect(),
        ids: freed,
    }
}

#[uniffi::export]
pub fn sl_remove_deep(elements: Vec<SlElement>, ids: Vec<String>) -> Vec<SlElement> {
    let els: Vec<SlideElement> = elements.into_iter().map(Into::into).collect();
    let id_set: HashSet<String> = ids.into_iter().collect();
    geometry::remove_deep(&els, &id_set)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn sl_flatten(elements: Vec<SlElement>) -> Vec<SlElement> {
    let els: Vec<SlideElement> = elements.into_iter().map(Into::into).collect();
    geometry::flatten(&els)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn sl_applying_plain_text(text: String, text_box: SlTextBox) -> Vec<SlParagraph> {
    let tb: SlideTextBox = text_box.into();
    geometry::applying_plain_text(&text, &tb)
        .into_iter()
        .map(Into::into)
        .collect()
}

// MARK: - Layout, Review & PPTX UniFFI Exports

#[uniffi::export]
pub fn sl_layout_text(
    theme: SlTheme,
    text_box: SlTextBox,
    frame: SlFrame,
    measured_widths: Vec<SlMeasuredWidth>,
    el: String,
    rot: Option<SlRotation>,
) -> SlTextLayoutResult {
    let tb: SlideTextBox = text_box.into();
    let table = layout::MeasureTable::from_entries(&measured_widths);
    layout::layout_text(
        &theme,
        &tb,
        frame,
        &|t, s, b, i, sz| table.measure(t, s, b, i, sz),
        &el,
        rot,
    )
}

#[uniffi::export]
pub fn sl_layout_slide(
    deck: SlDeck,
    slide: SlSlide,
    measured_widths: Vec<SlMeasuredWidth>,
) -> SlLaidSlide {
    let d: SlideDeck = deck.into();
    let s: Slide = slide.into();
    let table = layout::MeasureTable::from_entries(&measured_widths);
    layout::layout_slide(&d, &s, &|t, s, b, i, sz| table.measure(t, s, b, i, sz))
}

#[uniffi::export]
pub fn sl_deck_changes(base: SlDeck, head: SlDeck) -> Vec<SlDeckReviewChange> {
    let b: SlideDeck = base.into();
    let h: SlideDeck = head.into();
    layout::deck_changes_typed(&b, &h)
}

#[uniffi::export]
pub fn sl_resolve_deck(
    base: SlDeck,
    head: SlDeck,
    changes: Vec<SlDeckReviewChange>,
    decisions: Vec<SlReviewDecisionEntry>,
) -> SlDeck {
    let b: SlideDeck = base.into();
    let h: SlideDeck = head.into();
    layout::resolve_deck_typed(&b, &h, &changes, &decisions).into()
}

#[uniffi::export]
pub fn sl_merge_decks(base: SlDeck, mine: SlDeck, theirs: SlDeck) -> Option<SlDeck> {
    let b: SlideDeck = base.into();
    let m: SlideDeck = mine.into();
    let t: SlideDeck = theirs.into();
    layout::merge_decks(&b, &m, &t).map(Into::into)
}

#[uniffi::export]
pub fn sl_build_pptx_entries(deck: SlDeck, assets: Vec<SlAssetBytes>) -> Vec<SlPptxEntry> {
    let d: SlideDeck = deck.into();
    layout::build_pptx_entries(&d, &assets)
}

#[uniffi::export]
pub fn sl_export_pptx_zip(deck: SlDeck, assets: Vec<SlAssetBytes>) -> Vec<u8> {
    let d: SlideDeck = deck.into();
    let entries = layout::build_pptx_entries(&d, &assets);
    layout::zip_store_entries(&entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slides::schema::{
        SLIDE_HEIGHT, SLIDE_WIDTH, SlideAsset, SlideBackground, SlideDeckSize, SlideImageElement,
        SlideLineElement, SlideRun, SlideShapeElement, SlideTextElement,
    };
    use std::collections::BTreeMap;

    fn light_theme() -> SlTheme {
        schema::built_in_themes().remove("light").unwrap()
    }

    fn make_deck(slides: Vec<Slide>) -> SlideDeck {
        SlideDeck {
            schema: 1,
            size: SlideDeckSize {
                w: SLIDE_WIDTH,
                h: SLIDE_HEIGHT,
            },
            theme: light_theme(),
            assets: BTreeMap::new(),
            slides,
        }
    }

    fn shape_el(id: &str, x: f64, y: f64, w: f64, h: f64, shape: SlShapeKind) -> SlideElement {
        SlideElement::Shape(SlideShapeElement {
            id: id.into(),
            frame: SlFrame { x, y, w, h },
            rotation: None,
            placeholder: None,
            shape,
            fill: None,
            fill_opacity: None,
            stroke: None,
            stroke_width: None,
            stroke_opacity: None,
            dash: None,
            radius: None,
            text: None,
        })
    }

    #[test]
    fn schema_round_trips_all_element_types_and_themes() {
        let mut slide = schema::new_slide(SlLayoutKind::TitleBody);
        slide.elements.push(SlideElement::Shape(SlideShapeElement {
            id: "e_shape12345".into(),
            frame: SlFrame {
                x: 100.0,
                y: 100.0,
                w: 300.0,
                h: 200.0,
            },
            rotation: Some(15.0),
            placeholder: None,
            shape: SlShapeKind::Star5,
            fill: Some(SlideFill::Gradient(SlGradient {
                kind: "linear".into(),
                angle: 135.0,
                stops: vec!["accent".into(), "accent2".into()],
            })),
            fill_opacity: Some(0.9),
            stroke: Some("heading".into()),
            stroke_width: Some(4.0),
            stroke_opacity: None,
            dash: Some(SlDash::Dash),
            radius: None,
            text: None,
        }));
        slide.elements.push(SlideElement::Line(SlideLineElement {
            id: "e_line123456".into(),
            frame: SlFrame {
                x: 50.0,
                y: 50.0,
                w: 400.0,
                h: 0.0,
            },
            rotation: None,
            placeholder: None,
            stroke: "accent".into(),
            stroke_width: 6.0,
            stroke_opacity: None,
            dash: None,
            end_arrow: Some(true),
            start_arrow: None,
        }));
        slide.elements.push(SlideElement::Image(SlideImageElement {
            id: "e_img1234567".into(),
            frame: SlFrame {
                x: 10.0,
                y: 20.0,
                w: 300.0,
                h: 200.0,
            },
            rotation: None,
            placeholder: None,
            asset: "a1".into(),
            crop: Some(SlCrop {
                l: 0.1,
                t: 0.0,
                r: 0.1,
                b: 0.0,
            }),
            alt: Some("Diagram".into()),
            opacity: Some(0.8),
        }));
        let deck = make_deck(vec![slide]);
        let json = schema::encode_deck(&deck).unwrap();
        let decoded = schema::parse_deck(&json).unwrap();
        assert_eq!(decoded, deck);
        assert_eq!(schema::built_in_themes().len(), 10);
        assert_eq!(sl_theme_order().len(), 10);
        assert!(schema::parse_deck("{bad json").is_err());
    }

    #[test]
    fn color_paint_font_and_contrast_helpers() {
        let theme = light_theme();
        assert_eq!(
            schema::resolve_color(&theme, Some("#abc123"), SlThemeColorKey::Text),
            "#ABC123"
        );
        assert_eq!(
            schema::resolve_color(&theme, Some("accent"), SlThemeColorKey::Text),
            "#3B6FE0"
        );
        assert_eq!(
            schema::resolve_color(&theme, Some("unknown"), SlThemeColorKey::Heading),
            "#111418"
        );
        assert_eq!(schema::slot_of(&theme, Some("mono")), SlFontSlot::Mono);
        assert_eq!(schema::slot_of(&theme, Some("heading")), SlFontSlot::Sans);

        let grad = SlideFill::Gradient(SlGradient {
            kind: "linear".into(),
            angle: 90.0,
            stops: vec!["accent".into(), "accent2".into()],
        });
        assert_eq!(
            schema::resolve_paint(&theme, Some(&grad), SlThemeColorKey::Background),
            SlResolvedPaint::Gradient {
                angle: 90.0,
                start: "#3B6FE0".into(),
                end: "#E8A33D".into(),
            }
        );

        let rgba6 = schema::parse_hex_rgba("#FF8000");
        assert!((rgba6.r - 1.0).abs() < 1e-6);
        assert!((rgba6.a - 1.0).abs() < 1e-6);
        let rgba8 = schema::parse_hex_rgba("#0000FF80");
        assert!((rgba8.b - 1.0).abs() < 1e-6);
        assert!((rgba8.a - 128.0 / 255.0).abs() < 1e-6);

        assert!((schema::contrast_ratio("#FFFFFF", "#000000") - 21.0).abs() < 0.01);
        assert!(schema::contrast_issues(&theme).is_empty());

        let mut bad_theme = theme.clone();
        bad_theme.colors.muted = "#EEEEEE".into();
        assert!(!schema::contrast_issues(&bad_theme).is_empty());

        let gl = schema::gradient_line(0.0, 0.0, 0.0, 200.0, 100.0);
        assert!((gl.x1 - 0.0).abs() < 1e-6);
        assert!((gl.x2 - 200.0).abs() < 1e-6);
    }

    #[test]
    fn relayout_preserves_placeholders_and_slide_title() {
        let mut s = schema::new_slide(SlLayoutKind::Title);
        assert_eq!(schema::slide_title(&s), "Title");
        let relaid = schema::relayout(&s, SlLayoutKind::ImageRight);
        assert_eq!(relaid.layout, SlLayoutKind::ImageRight);
        assert!(
            relaid
                .elements
                .iter()
                .any(|e| e.placeholder() == Some("image"))
        );

        // Relayout to blank drops image slot placeholder
        let blank = schema::relayout(&relaid, SlLayoutKind::Blank);
        assert!(!blank.elements.iter().any(SlideElement::is_image_slot));

        s.elements.clear();
        assert_eq!(schema::slide_title(&s), "Untitled slide");
    }

    #[test]
    fn all_21_preset_shapes_produce_valid_geometry_and_svg_paths() {
        let frame = SlFrame {
            x: 100.0,
            y: 200.0,
            w: 400.0,
            h: 300.0,
        };
        for kind in SlShapeKind::ALL {
            let geom = geometry::shape_geometry(kind, frame, 24.0);
            assert!(!geom.segs.is_empty(), "{kind:?} segs should not be empty");
            assert!(
                geom.text.w > 0.0 && geom.text.h > 0.0,
                "{kind:?} text box should have positive size"
            );
            let svg = geometry::svg_path(&geom.segs);
            assert!(svg.starts_with('M') && svg.ends_with('Z'));
        }
    }

    #[test]
    fn arrange_align_distribute_snap_and_group() {
        let a = shape_el("e_a", 0.0, 0.0, 100.0, 100.0, SlShapeKind::Rect);
        let b = shape_el("e_b", 500.0, 200.0, 100.0, 100.0, SlShapeKind::Ellipse);
        let c = shape_el("e_c", 100.0, 0.0, 100.0, 100.0, SlShapeKind::Diamond);

        let mut frames = HashMap::new();
        frames.insert("e_a".into(), a.frame());
        frames.insert("e_b".into(), b.frame());
        frames.insert("e_c".into(), c.frame());
        let dist = geometry::distribute_frames(&frames, true);
        assert_eq!(dist["e_c"].x, 250.0);

        let aligned = geometry::align_frames(
            &frames,
            SlAlignOp::Right,
            SlBox {
                l: 0.0,
                t: 0.0,
                r: 600.0,
                b: 300.0,
            },
        );
        assert_eq!(aligned["e_a"].x, 500.0);

        let ids: HashSet<String> = ["e_a".into(), "e_b".into()].into_iter().collect();
        let (grouped_els, gid) = geometry::group_elements(&[a.clone(), b.clone()], &ids).unwrap();
        assert_eq!(grouped_els.len(), 1);
        let scaled = geometry::with_frame(
            &grouped_els[0],
            SlFrame {
                x: 0.0,
                y: 0.0,
                w: 1200.0,
                h: 600.0,
            },
        );
        assert_eq!(scaled.frame().w, 1200.0);

        let g_ids: HashSet<String> = [gid].into_iter().collect();
        let (ungrouped, freed) = geometry::ungroup_elements(&grouped_els, &g_ids);
        assert_eq!(ungrouped.len(), 2);
        assert_eq!(freed, vec!["e_a", "e_b"]);

        let snapped = geometry::snap_move(
            SlBox {
                l: 956.0,
                t: 0.0,
                r: 1056.0,
                b: 100.0,
            },
            1920.0,
            1080.0,
            &[],
            14.0,
        );
        assert_eq!(snapped.dx, 4.0);
        assert!(snapped.guides_x.contains(&960.0));

        // Reorder & duplicate
        let reordered = geometry::reorder(
            &[a.clone(), b.clone(), c.clone()],
            &["e_a".into()].into_iter().collect(),
            SlZOrder::Front,
        );
        assert_eq!(reordered.last().unwrap().id(), "e_a");

        let (duped, dup_ids) =
            geometry::duplicate(&[a, b], &["e_a".into()].into_iter().collect(), 40.0);
        assert_eq!(duped.len(), 3);
        assert_eq!(dup_ids.len(), 1);
        assert_eq!(duped[1].frame().x, 40.0);
    }

    #[test]
    fn remove_deep_and_applying_plain_text() {
        let a = shape_el("e_a", 0.0, 0.0, 100.0, 100.0, SlShapeKind::Rect);
        let b = shape_el("e_b", 200.0, 0.0, 100.0, 100.0, SlShapeKind::Rect);
        let (grouped, _) =
            geometry::group_elements(&[a, b], &["e_a".into(), "e_b".into()].into_iter().collect())
                .unwrap();
        // Removing one child from a 2-child group dissolves the group
        let after = geometry::remove_deep(&grouped, &["e_a".into()].into_iter().collect());
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].id(), "e_b");

        let empty_box = SlideTextBox {
            paragraphs: vec![],
            valign: Some("top".into()),
        };
        let next = geometry::applying_plain_text("Line 1\nLine 2", &empty_box);
        assert_eq!(next.len(), 2);
        assert_eq!(next[0].runs[0].text, "Line 1");
        assert_eq!(next[1].runs[0].text, "Line 2");
    }

    #[test]
    fn layout_slide_wraps_text_detects_overflow_and_handles_images() {
        let long_text = vec!["presentation"; 40].join(" ");
        let el = SlideElement::Text(SlideTextElement {
            id: "e_overflow12".into(),
            frame: SlFrame {
                x: 0.0,
                y: 0.0,
                w: 200.0,
                h: 80.0,
            },
            rotation: None,
            placeholder: None,
            paragraphs: vec![SlideParagraph {
                runs: vec![SlideRun {
                    text: long_text,
                    size: 48.0,
                    bold: None,
                    italic: None,
                    underline: None,
                    strike: None,
                    color: None,
                    highlight: Some("accent2".into()),
                    font: None,
                }],
                align: Some("justify".into()),
                bullet: Some("number".into()),
                level: Some(0),
                space_before: None,
                line_spacing: None,
            }],
            valign: Some("top".into()),
        });
        let img = SlideElement::Image(SlideImageElement {
            id: "e_img1".into(),
            frame: SlFrame {
                x: 300.0,
                y: 100.0,
                w: 400.0,
                h: 200.0,
            },
            rotation: None,
            placeholder: None,
            asset: "a1".into(),
            crop: None,
            alt: None,
            opacity: None,
        });
        let mut deck = make_deck(vec![Slide {
            id: "s_1".into(),
            layout: SlLayoutKind::Blank,
            background: Some(SlideBackground {
                color: SlideFill::Solid("background".into()),
            }),
            notes: None,
            hidden: None,
            elements: vec![el, img],
        }]);
        deck.assets.insert(
            "a1".into(),
            SlideAsset {
                mime: "image/png".into(),
                w: 800,
                h: 800,
                alt: Some("Square".into()),
            },
        );

        let laid = layout::layout_slide(&deck, &deck.slides[0], &layout::estimate_text_width);
        assert!(laid.overflow.contains(&"e_overflow12".to_string()));
        assert!(laid.ops.len() > 3);
        assert!(
            laid.ops
                .iter()
                .any(|op| matches!(op, SlDrawOp::Highlight { .. }))
        );
        assert!(
            laid.ops
                .iter()
                .any(|op| matches!(op, SlDrawOp::Image { .. }))
        );

        // Degenerate image source does not produce NaN
        let src_zero = geometry::image_source(
            SlFrame {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 100.0,
            },
            None,
            800,
            600,
        );
        assert!(
            src_zero.x.is_finite()
                && src_zero.y.is_finite()
                && src_zero.w.is_finite()
                && src_zero.h.is_finite()
        );
        let zero_asset = geometry::image_source(
            SlFrame {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
            },
            None,
            0,
            0,
        );
        assert_eq!(
            zero_asset,
            SlFrame {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0
            }
        );
    }

    #[test]
    fn review_diff_resolve_and_three_way_merge() {
        let s1 = Slide {
            id: "s_1".into(),
            layout: SlLayoutKind::Blank,
            background: None,
            notes: None,
            hidden: None,
            elements: vec![],
        };
        let s2 = Slide {
            id: "s_2".into(),
            layout: SlLayoutKind::Blank,
            background: None,
            notes: None,
            hidden: None,
            elements: vec![],
        };
        let base = make_deck(vec![s1, s2]);

        let mut mine = base.clone();
        mine.slides[0].notes = Some("My note".into());
        let mut theirs = base.clone();
        theirs.slides[1].notes = Some("Persona note".into());

        let merged = layout::merge_decks(&base, &mine, &theirs).unwrap();
        assert_eq!(merged.slides[0].notes.as_deref(), Some("My note"));
        assert_eq!(merged.slides[1].notes.as_deref(), Some("Persona note"));

        let mut theirs_conflict = base.clone();
        theirs_conflict.slides[0].notes = Some("Conflicting note".into());
        assert!(layout::merge_decks(&base, &mine, &theirs_conflict).is_none());

        // Review changes + reject reverts back to base
        let changes = layout::deck_changes(&base, &mine).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, SlReviewChangeKind::Modified);
        let resolved = layout::resolve_deck(
            &base,
            &mine,
            &changes,
            &[SlReviewDecisionEntry {
                id: changes[0].id,
                decision: SlReviewDecision::Reject,
            }],
        )
        .unwrap();
        assert_eq!(resolved.slides[0].notes, None);
    }

    #[test]
    fn pptx_builder_and_zip_produce_valid_archive() {
        let mut s1 = schema::new_slide(SlLayoutKind::Title);
        s1.notes = Some("Welcome & intro <script>".into());
        let s2 = schema::new_slide(SlLayoutKind::TwoColumn);
        let deck = make_deck(vec![s1, s2]);
        let entries = layout::build_pptx_entries(&deck, &[]);
        let zip = layout::zip_store_entries(&entries);
        assert!(zip.len() > 400);
        assert_eq!(&zip[0..4], &[0x50, 0x4B, 0x03, 0x04]);
        let text = String::from_utf8_lossy(&zip);
        assert!(text.contains("ppt/presentation.xml"));
        assert!(text.contains("ppt/slides/slide1.xml"));
        assert!(text.contains("ppt/slides/slide2.xml"));
        assert!(text.contains("ppt/notesSlides/notesSlide1.xml"));
        assert!(text.contains("Welcome &amp; intro &lt;script&gt;"));
    }
}
