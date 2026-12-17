//! Render both editors from the same scene operations as the Apple clients.
use super::*;
use ds::{DsBox, DsDrawOp as Draw, DsResolvedPaint as Paint};
use sl::{SlDrawOp as Slide, SlResolvedPaint};
fn paint(p: SlResolvedPaint) -> Paint {
    match p {
        SlResolvedPaint::Solid { color } => Paint::Color { hex: color },
        SlResolvedPaint::Gradient { angle, start, end } => Paint::Gradient { angle, start, end },
    }
}
fn frame(f: sl::SlFrame) -> DsBox {
    DsBox {
        x: f.x,
        y: f.y,
        w: f.w,
        h: f.h,
    }
}
fn append(ops: &mut Vec<Draw>, op: Slide) {
    let (rot, draw) = match op {
        Slide::Text {
            x,
            y,
            text,
            bold,
            italic,
            size,
            color,
            el,
            rot,
            ..
        } => (
            rot,
            Draw::Text {
                x,
                y,
                text,
                weight: if bold { 700 } else { 400 },
                italic,
                size,
                fill: color,
                opacity: 1.,
                el,
            },
        ),
        Slide::Rect {
            x,
            y,
            w,
            h,
            r,
            fill,
            stroke,
            sw,
            dash,
            fill_opacity,
            el,
            rot,
            ..
        } => (
            rot,
            Draw::Rect {
                x,
                y,
                w,
                h,
                r,
                fill: fill.map(paint),
                stroke,
                sw,
                dash,
                opacity: fill_opacity.unwrap_or(1.),
                el: el.unwrap_or_default(),
            },
        ),
        Slide::Ellipse {
            x,
            y,
            w,
            h,
            fill,
            stroke,
            sw,
            dash,
            fill_opacity,
            el,
            rot,
            ..
        } => (
            rot,
            Draw::Ellipse {
                x,
                y,
                w,
                h,
                fill: fill.map(paint),
                stroke,
                sw,
                dash,
                opacity: fill_opacity.unwrap_or(1.),
                el,
            },
        ),
        Slide::Highlight {
            x,
            y,
            w,
            h,
            fill,
            el,
            rot,
        } => (
            rot,
            Draw::Rect {
                x,
                y,
                w,
                h,
                r: 0.,
                fill: Some(Paint::Color { hex: fill }),
                stroke: None,
                sw: 0.,
                dash: vec![],
                opacity: 1.,
                el,
            },
        ),
        Slide::Image {
            x,
            y,
            w,
            h,
            asset,
            src,
            alt,
            opacity,
            el,
            rot,
        } => (
            rot,
            Draw::Image {
                x,
                y,
                w,
                h,
                r: 0.,
                asset,
                src: frame(src),
                iw: 0,
                ih: 0,
                alt,
                opacity: opacity.unwrap_or(1.),
                el,
            },
        ),
        Slide::Path {
            segs,
            frame: f,
            fill,
            stroke,
            sw,
            dash,
            fill_opacity,
            el,
            rot,
            ..
        } => (
            rot,
            Draw::Path {
                d: sl::sl_svg_path(segs),
                box_rect: frame(f),
                fill: fill.map(paint),
                stroke,
                sw,
                dash,
                opacity: fill_opacity.unwrap_or(1.),
                el,
                cap: None,
                join: None,
            },
        ),
        Slide::Line {
            x1,
            y1,
            x2,
            y2,
            stroke,
            sw,
            dash,
            stroke_opacity,
            el,
            rot,
            ..
        } => (
            rot,
            Draw::Polyline {
                points: vec![ds::DsPt { x: x1, y: y1 }, ds::DsPt { x: x2, y: y2 }],
                stroke,
                sw,
                dash,
                join: None,
                opacity: stroke_opacity.unwrap_or(1.),
                el,
            },
        ),
    };
    if let Some(r) = rot {
        ops.push(Draw::Rotate {
            deg: r.deg,
            cx: r.cx,
            cy: r.cy,
        });
        ops.push(draw);
        ops.push(Draw::Unrotate);
    } else {
        ops.push(draw)
    }
}
pub(super) fn scene(
    p: Destination,
    doc: &Value,
    index: usize,
    images: &Artwork,
) -> Option<usvg::Tree> {
    let (bounds, ops, bg) = match p {
        Designs => {
            let page = array(doc, "pages").get(index)?;
            let layout = ds::ds_layout_page(doc.to_string(), page.to_string()).ok()?;
            let ops = layout
                .nodes
                .into_iter()
                .flat_map(|n| n.ops)
                .chain(layout.connectors)
                .collect();
            (layout.box_rect, ops, layout.background)
        }
        Slides => {
            let deck = sl::sl_parse_deck(doc.to_string()).ok()?;
            let slide = deck.slides.get(index)?.clone();
            let bounds = DsBox {
                x: 0.,
                y: 0.,
                w: deck.size.w,
                h: deck.size.h,
            };
            let mut ops = vec![];
            for op in sl::sl_layout_slide(deck, slide, vec![]).ops {
                append(&mut ops, op)
            }
            (bounds, ops, None)
        }
        _ => return None,
    };
    if !(bounds.w > 0. && bounds.h > 0. && bounds.w <= 16384. && bounds.h <= 16384.) {
        return None;
    }
    // Convert editor text to paths before handing the scene to GPUI. Its SVG
    // renderer has no font database. Re-serializing the parsed tree also keeps
    // raw document attributes and external image references out of exports.
    // Designs use an open transparent canvas unless the page explicitly defines
    // a background color, so gaps between mockup frames show the stage grid.
    let svg_bg = match p {
        Designs => bg.as_deref(),
        Slides => Some(bg.as_deref().unwrap_or("#ffffff")),
        _ => bg.as_deref(),
    };
    let raw = ds::edit_export::export_svg_with_images(
        bounds.into(),
        &ops.into_iter().map(Into::into).collect::<Vec<_>>(),
        svg_bg,
        |key| {
            let image = images.get(key)?;
            Some((key.to_string(), image.width, image.height))
        },
    );
    static FONTS: std::sync::OnceLock<Arc<usvg::fontdb::Database>> = std::sync::OnceLock::new();
    let fonts = FONTS.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        db.set_sans_serif_family(if cfg!(target_os = "macos") {
            "Helvetica Neue"
        } else {
            "DejaVu Sans"
        });
        Arc::new(db)
    });
    let opts = usvg::Options {
        fontdb: fonts.clone(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_string: Box::new(|key, _| {
                let image = images.get(key)?;
                Some(if image.jpeg {
                    usvg::ImageKind::JPEG(image.bytes.clone())
                } else {
                    usvg::ImageKind::PNG(image.bytes.clone())
                })
            }),
            resolve_data: Box::new(|_, _, _| None),
        },
        ..Default::default()
    };
    usvg::Tree::from_str(&raw, &opts).ok()
}
pub(super) fn render(
    p: Destination,
    doc: &Value,
    index: usize,
    images: &Artwork,
) -> Option<String> {
    Some(scene(p, doc, index, images)?.to_string(&usvg::WriteOptions::default()))
}
pub(super) fn preview(
    p: Destination,
    doc: &Value,
    index: usize,
    images: &Artwork,
) -> Option<image::RgbaImage> {
    preview_max(p, doc, index, images, 1600.)
}

pub(super) fn preview_max(
    p: Destination,
    doc: &Value,
    index: usize,
    images: &Artwork,
    max_dim: f32,
) -> Option<image::RgbaImage> {
    let tree = scene(p, doc, index, images)?;
    let size = tree.size();
    let scale = (max_dim / size.width().max(size.height()).max(1.)).min(3.);
    let w = (size.width() * scale).ceil().max(1.) as u32;
    let h = (size.height() * scale).ceil().max(1.) as u32;
    let mut canvas = resvg::tiny_skia::Pixmap::new(w, h)?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut canvas.as_mut(),
    );
    let mut pixels = canvas.take();
    // GPUI's RenderImage consumes BGRA.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    image::RgbaImage::from_raw(w, h, pixels)
}
