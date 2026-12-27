//! Render both editors from the same scene operations as the Apple clients.
use super::*;
pub(super) fn scene(
    p: Destination,
    doc: &Value,
    index: usize,
    images: &Artwork,
) -> Option<usvg::Tree> {
    if p != Designs {
        return None;
    }
    let page = array(doc, "pages").get(index)?;
    let layout = ds::ds_layout_page(doc.to_string(), page.to_string()).ok()?;
    let (bounds, bg) = (layout.box_rect, layout.background);
    let ops: Vec<_> = layout
        .nodes
        .into_iter()
        .flat_map(|n| n.ops)
        .chain(layout.connectors)
        .collect();
    if !(bounds.w > 0. && bounds.h > 0. && bounds.w <= 16384. && bounds.h <= 16384.) {
        return None;
    }
    // Convert editor text to paths before handing the scene to GPUI. Its SVG
    // renderer has no font database. Re-serializing the parsed tree also keeps
    // raw document attributes and external image references out of exports.
    // Designs use an open transparent canvas unless the page explicitly defines
    // a background color, so gaps between mockup frames show the stage grid.
    let svg_bg = bg.as_deref();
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
