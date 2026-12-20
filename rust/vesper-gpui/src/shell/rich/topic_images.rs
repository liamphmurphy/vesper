//! Adaptive multi-image topic strip rendered above web-sourced assistant
//! replies. Reuses the authenticated `/api/v1/chat-messages/{id}/link-previews`
//! cache so no third-party hosts are contacted directly from the client.

use super::*;
use gpui_kit_assets::IconName as Glyph;
use std::collections::HashMap;
use vesper_client_chat::chat::topic_images::{
    SINGLE_PORTRAIT_THUMB_HEIGHT, SINGLE_PORTRAIT_THUMB_WIDTH, TopicImageCandidate,
    TopicImageLayout, plan_topic_image_layout, select_topic_images, should_show_topic_images,
};

#[derive(Clone)]
struct ResolvedImage {
    candidate: TopicImageCandidate,
    image: Arc<Image>,
}

/// Checks whether a completed assistant reply should look up cached topic
/// images (it cites web URLs and does not already render an explicit visual
/// fence).
pub(super) fn eligible(markdown: &str) -> bool {
    (markdown.contains("https://") || markdown.contains("http://"))
        && should_show_topic_images(markdown)
}

/// Renders the adaptive topic-image strip (or its fullscreen viewer when open)
/// for a stored assistant reply. Collapses to `None` when nothing qualifies.
pub(super) fn render(
    markdown: &str,
    row_id: usize,
    reply: &Reply,
    w: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    if !eligible(markdown) {
        return None;
    }
    let owner = reply.owner.upgrade()?;
    let ws = owner.read(cx);
    reply.current(ws)?;
    let msg_id = reply
        .message
        .as_deref()
        .filter(|id| briefing::identifier(id))?;
    let client = ws.client.clone()?;
    let epoch = ws.account.epoch;

    let previews = references::metadata(
        format!("/api/v1/chat-messages/{msg_id}/link-previews"),
        reply,
        w,
        cx,
    );
    let rows = previews["previews"].as_array()?;

    let mut raw_candidates = Vec::new();
    let mut images_by_path: HashMap<String, Arc<Image>> = HashMap::new();
    for row in rows {
        let Some(url) = row["url"].as_str().filter(|u| safe_link(u)) else {
            continue;
        };
        let Some(path) = briefing::preview_path(row) else {
            continue;
        };
        let (image, dims) = match briefing::preview_image_load(&client, epoch, &path, w, cx) {
            briefing::PreviewImageLoad::Ready(im, dims) => (im, dims),
            briefing::PreviewImageLoad::Loading | briefing::PreviewImageLoad::Failed => continue,
        };
        images_by_path.insert(path.clone(), image);
        raw_candidates.push(TopicImageCandidate {
            source_url: url.to_owned(),
            image_path: path,
            title: row["title"].as_str().unwrap_or_default().to_owned(),
            site: row["site"].as_str().unwrap_or_default().to_owned(),
            width: dims.map(|(x, _)| x),
            height: dims.map(|(_, y)| y),
        });
    }

    let selected = select_topic_images(&raw_candidates);
    if selected.is_empty() {
        return None;
    }
    let gallery: Vec<ResolvedImage> = selected
        .iter()
        .filter_map(|c| {
            let image = images_by_path.get(&c.image_path)?.clone();
            Some(ResolvedImage {
                candidate: c.clone(),
                image,
            })
        })
        .collect();
    if gallery.is_empty() {
        return None;
    }

    let viewer = viewer::Viewer::new(w, cx);
    let cursor = w.use_keyed_state(
        format!("topic-images-{epoch}-{msg_id}-{row_id}"),
        cx,
        |_, _| 0usize,
    );
    let active_index = (*cursor.read(cx)).min(gallery.len().saturating_sub(1));

    if viewer.full {
        return Some(fullscreen_gallery(
            row_id,
            &gallery,
            active_index,
            &cursor,
            &viewer,
            cx,
        ));
    }

    let available_width = frame::base(f32::from(w.viewport_size().width), false)
        .let_unused_width_estimate(f32::from(w.viewport_size().width));
    let layout = plan_topic_image_layout(&selected, available_width);
    let element = match layout {
        TopicImageLayout::Empty => return None,
        TopicImageLayout::SinglePortraitFeature { image } => {
            single_portrait_card(row_id, &image, &images_by_path, &cursor, &viewer)
        }
        TopicImageLayout::SingleBanner { image, height } => {
            let im = images_by_path.get(&image.image_path)?.clone();
            tile_button(
                ("topic-img-banner", row_id),
                "topic-image-tile-0",
                &image,
                im,
                None,
                None,
                0,
                cursor.clone(),
                viewer.clone(),
            )
            .w_full()
            .h(px(height))
            .rounded(px(12.))
            .into_any_element()
        }
        TopicImageLayout::CompactStrip {
            images,
            height,
            gap,
        } => {
            let mut strip = div()
                .id(("topic-images-compact", row_id))
                .flex()
                .flex_row()
                .w_full()
                .h(px(height))
                .gap(px(gap))
                .overflow_x_scroll()
                .debug_selector(|| "topic-images-compact".into());
            let tile_w = (available_width * 0.72).clamp(180., 320.);
            for (ix, item) in images.iter().enumerate() {
                let Some(im) = images_by_path.get(&item.image_path).cloned() else {
                    continue;
                };
                strip = strip.child(
                    tile_button(
                        ("topic-img-strip", row_id * 32 + ix),
                        "topic-image-tile",
                        item,
                        im,
                        None,
                        None,
                        ix,
                        cursor.clone(),
                        viewer.clone(),
                    )
                    .flex_none()
                    .w(px(tile_w))
                    .h_full()
                    .rounded(px(12.)),
                );
            }
            strip.into_any_element()
        }
        TopicImageLayout::Pair {
            left,
            right,
            left_fraction,
            height,
            gap,
        } => {
            let left_im = images_by_path.get(&left.image_path)?.clone();
            let right_im = images_by_path.get(&right.image_path)?.clone();
            div()
                .flex()
                .flex_row()
                .w_full()
                .h(px(height))
                .gap(px(gap))
                .debug_selector(|| "topic-images-pair".into())
                .child(
                    tile_button(
                        ("topic-img-pair-l", row_id),
                        "topic-image-tile-0",
                        &left,
                        left_im,
                        None,
                        None,
                        0,
                        cursor.clone(),
                        viewer.clone(),
                    )
                    .flex_grow_1()
                    .flex_basis(relative(left_fraction))
                    .h_full()
                    .rounded(px(12.)),
                )
                .child(
                    tile_button(
                        ("topic-img-pair-r", row_id),
                        "topic-image-tile-1",
                        &right,
                        right_im,
                        None,
                        None,
                        1,
                        cursor.clone(),
                        viewer.clone(),
                    )
                    .flex_grow_1()
                    .flex_basis(relative(1.0 - left_fraction))
                    .h_full()
                    .rounded(px(12.)),
                )
                .into_any_element()
        }
        TopicImageLayout::Bento {
            lead,
            top_right,
            bottom_right,
            overflow,
            lead_fraction,
            height,
            gap,
        } => {
            let lead_im = images_by_path.get(&lead.image_path)?.clone();
            let tr_im = images_by_path.get(&top_right.image_path)?.clone();
            let br_im = images_by_path.get(&bottom_right.image_path)?.clone();
            let total = gallery.len();
            let overflow_label = (overflow > 0).then(|| format!("+{overflow}"));
            let count_badge = (overflow == 0 && total > 1).then(|| format!("{total} ↗"));
            div()
                .flex()
                .flex_row()
                .w_full()
                .h(px(height))
                .gap(px(gap))
                .debug_selector(|| "topic-images-bento".into())
                .child(
                    tile_button(
                        ("topic-img-lead", row_id),
                        "topic-image-tile-0",
                        &lead,
                        lead_im,
                        None,
                        None,
                        0,
                        cursor.clone(),
                        viewer.clone(),
                    )
                    .flex_grow_1()
                    .flex_basis(relative(lead_fraction))
                    .h_full()
                    .rounded(px(12.)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_grow_1()
                        .flex_basis(relative(1.0 - lead_fraction))
                        .h_full()
                        .gap(px(gap))
                        .child(
                            tile_button(
                                ("topic-img-tr", row_id),
                                "topic-image-tile-1",
                                &top_right,
                                tr_im,
                                None,
                                None,
                                1,
                                cursor.clone(),
                                viewer.clone(),
                            )
                            .flex_1()
                            .w_full()
                            .rounded(px(10.)),
                        )
                        .child(
                            tile_button(
                                ("topic-img-br", row_id),
                                "topic-image-tile-2",
                                &bottom_right,
                                br_im,
                                overflow_label,
                                count_badge,
                                2,
                                cursor.clone(),
                                viewer.clone(),
                            )
                            .flex_1()
                            .w_full()
                            .rounded(px(10.)),
                        ),
                )
                .into_any_element()
        }
    };

    let wrapped = viewer.wrap(
        div()
            .w_full()
            .mb_1()
            .debug_selector(|| "topic-images-strip".into())
            .child(element),
        cx,
    );
    Some(wrapped.into_any_element())
}

trait WidthEstimate {
    fn let_unused_width_estimate(self, viewport_width: f32) -> f32;
}

impl WidthEstimate for Div {
    fn let_unused_width_estimate(self, viewport_width: f32) -> f32 {
        // Match the chat reading lane (680 pt max) minus horizontal padding.
        (viewport_width - 72.0).clamp(280.0, 680.0)
    }
}

fn single_portrait_card(
    row_id: usize,
    item: &TopicImageCandidate,
    images_by_path: &HashMap<String, Arc<Image>>,
    cursor: &Entity<usize>,
    viewer: &viewer::Viewer,
) -> AnyElement {
    let Some(im) = images_by_path.get(&item.image_path).cloned() else {
        return div().into_any_element();
    };
    let title = if item.title.trim().is_empty() {
        item.domain()
    } else {
        item.title.clone()
    };
    let domain = item.domain();
    let open_cursor = cursor.clone();
    let open_viewer = viewer.clone();
    div()
        .id(("topic-img-portrait-card", row_id))
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .p_2()
        .w_full()
        .rounded(px(12.))
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER))
        .cursor_pointer()
        .debug_selector(|| "topic-images-single-portrait".into())
        .on_click(move |_, w, cx| {
            open_cursor.update(cx, |ix, _| *ix = 0);
            open_viewer.toggle(w, cx);
        })
        .child(
            div()
                .flex_none()
                .w(px(SINGLE_PORTRAIT_THUMB_WIDTH))
                .h(px(SINGLE_PORTRAIT_THUMB_HEIGHT))
                .rounded(px(10.))
                .overflow_hidden()
                .bg(rgb(hig::RAISED))
                .child(img(im).size_full().object_fit(ObjectFit::Cover)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .items_start()
                .min_w_0()
                .gap_1p5()
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT))
                        .truncate()
                        .child(title),
                )
                .when(!domain.is_empty(), |d| {
                    d.child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_full()
                            .bg(rgb(hig::RAISED))
                            .text_size(px(12.))
                            .text_color(rgb(hig::BLUE))
                            .child(domain),
                    )
                }),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn tile_button(
    id: impl Into<ElementId>,
    selector: &'static str,
    item: &TopicImageCandidate,
    image: Arc<Image>,
    overflow_label: Option<String>,
    count_badge: Option<String>,
    index: usize,
    cursor: Entity<usize>,
    viewer: viewer::Viewer,
) -> Stateful<Div> {
    let domain = item.domain();
    let has_overflow = overflow_label.is_some();
    div()
        .id(id)
        .relative()
        .overflow_hidden()
        .bg(rgb(hig::RAISED))
        .border_1()
        .border_color(rgb(hig::LINE))
        .cursor_pointer()
        .debug_selector(move || selector.into())
        .on_click(move |_, w, cx| {
            cx.stop_propagation();
            cursor.update(cx, |slot, _| *slot = index);
            viewer.toggle(w, cx);
        })
        .child(img(image).size_full().object_fit(ObjectFit::Cover))
        .when(has_overflow, |d| {
            d.child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(gpui::rgba(0x0f0f1694)) // hig-content: photo overflow scrim
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(gpui::rgb(0xffffff)) // hig-content: text on photo scrim
                            .child(overflow_label.unwrap_or_default()),
                    ),
            )
        })
        .when(!has_overflow && !domain.is_empty(), |d| {
            d.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(44.))
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(gpui::rgba(0x0f0f1600), 0.), // hig-content: photo scrim top
                        linear_color_stop(gpui::rgba(0x0f0f16b8), 1.), // hig-content: photo scrim bottom
                    )),
            )
            .child(
                div()
                    .absolute()
                    .left_2()
                    .bottom_2()
                    .px_2()
                    .py_0p5()
                    .rounded_full()
                    .bg(gpui::rgba(0x14141cc7)) // hig-content: attribution pill over photo
                    .text_size(px(12.))
                    .text_color(gpui::rgb(0xffffff)) // hig-content: text on photo pill
                    .truncate()
                    .child(domain),
            )
        })
        .when_some(count_badge, |d, badge| {
            d.child(
                div()
                    .absolute()
                    .right_2()
                    .bottom_2()
                    .px_2()
                    .py_0p5()
                    .rounded_full()
                    .bg(gpui::rgba(0x14141cc7)) // hig-content: count badge over photo
                    .text_size(px(12.))
                    .text_color(rgb(hig::BLUE))
                    .child(badge),
            )
        })
}

fn fullscreen_gallery(
    row_id: usize,
    gallery: &[ResolvedImage],
    active: usize,
    cursor: &Entity<usize>,
    viewer: &viewer::Viewer,
    cx: &App,
) -> AnyElement {
    let entry = &gallery[active];
    let count = gallery.len();
    let title = if entry.candidate.title.trim().is_empty() {
        entry.candidate.domain()
    } else {
        entry.candidate.title.clone()
    };
    let domain = entry.candidate.domain();
    let height = (f32::from(viewer.size.height) - 180.).max(220.);
    let prev_cursor = cursor.clone();
    let next_cursor = cursor.clone();
    let panel = div()
        .flex()
        .flex_col()
        .size_full()
        .p_4()
        .gap_3()
        .bg(rgb(SURFACE))
        .debug_selector(|| "topic-images-fullscreen".into())
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(15.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(TEXT))
                                .truncate()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(MUTED))
                                .child(format!("{domain} · {} of {count}", active + 1)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .when(count > 1, |d| {
                            d.child(
                                Button::new(("topic-img-prev", row_id))
                                    .small()
                                    .icon(Glyph::ChevronLeft)
                                    .accessibility_label("Previous image")
                                    .tooltip("Previous image")
                                    .on_click(move |_, _, cx| {
                                        prev_cursor.update(cx, |ix, cx| {
                                            *ix = (active + count - 1) % count;
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new(("topic-img-next", row_id))
                                    .small()
                                    .icon(Glyph::ChevronRight)
                                    .accessibility_label("Next image")
                                    .tooltip("Next image")
                                    .debug_selector(|| "topic-images-next".into())
                                    .on_click(move |_, _, cx| {
                                        next_cursor.update(cx, |ix, cx| {
                                            *ix = (active + 1) % count;
                                            cx.notify();
                                        });
                                    }),
                            )
                        })
                        .child(plans::external(
                            "topic-source",
                            "Source",
                            &entry.candidate.source_url,
                        ))
                        .child(viewer.button()),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(height))
                .rounded(px(12.))
                .overflow_hidden()
                .bg(rgb(hig::SUNKEN))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    img(entry.image.clone())
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                ),
        );
    viewer.wrap(panel, cx).into_any_element()
}
