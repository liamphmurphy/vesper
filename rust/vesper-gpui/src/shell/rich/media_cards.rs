//! Artwork and saved IDs come only from the preview of this assistant turn.
pub(super) mod gallery;
mod video;
use super::*;
use briefing::PreviewImageLoad as PictureState;
use controls::{State, chip};
use frame::color;
use gpui_kit_assets::IconName as Glyph;
use special::{row, stack, strong};

struct Media<'a> {
    reply: Option<&'a Reply>,
    previews: Value,
}

impl<'a> Media<'a> {
    fn new(reply: Option<&'a Reply>, w: &mut Window, cx: &mut App) -> Self {
        let previews = reply.map(|r| r.previews(w, cx)).unwrap_or_default();
        Self { reply, previews }
    }
    fn meta(&self, url: &str) -> &Value {
        self.previews["previews"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["url"] == url))
            .unwrap_or(&Value::Null)
    }
    fn picture_state(
        &self,
        image: Option<&str>,
        link: Option<&str>,
        w: &mut Window,
        cx: &mut App,
    ) -> PictureState {
        let has_target = [image, link].into_iter().flatten().any(safe_link);
        if !has_target {
            return PictureState::Failed;
        }
        let Some(reply) = self.reply else {
            return PictureState::Failed;
        };
        let Some(owner) = reply.owner.upgrade() else {
            return PictureState::Failed;
        };
        let ws = owner.read(cx);
        if reply.current(ws).is_none() {
            return PictureState::Failed;
        }
        let Some(client) = ws.client.clone() else {
            return PictureState::Failed;
        };
        let epoch = ws.account.epoch;
        if self.previews.is_null() {
            return PictureState::Loading;
        }
        let urls = [image, link].into_iter().flatten().filter(|u| safe_link(u));
        if let Some(path) = urls
            .clone()
            .find_map(|url| briefing::preview_path(self.meta(url)))
        {
            return ws
                .media
                .previews
                .clone()
                .image(&client, epoch, &path, w, cx);
        }
        if self.previews["loading"] == true && urls.clone().any(|url| self.meta(url).is_null()) {
            return PictureState::Loading;
        }
        PictureState::Failed
    }
    fn saved(&self, url: &str, cx: &App) -> Option<String> {
        let owner = self.reply?.owner.upgrade()?;
        if let Some(id) = owner.read(cx).hub.saved_links.get(url) {
            return id.clone();
        }
        self.meta(url)["saved_id"]
            .as_str()
            .filter(|id| briefing::identifier(id))
            .map(str::to_owned)
    }
    fn bookmark<'b>(
        &self,
        key: impl Into<ElementId>,
        urls: impl Iterator<Item = &'b str>,
        compact: bool,
        cx: &App,
    ) -> Button {
        let mut targets = std::collections::BTreeMap::new();
        let owner = self.reply.and_then(|r| r.owner.upgrade());
        let mut busy = false;
        let mut retry = false;
        for url in urls.filter(|u| safe_link(u)) {
            let receipt = owner
                .as_ref()
                .and_then(|o| o.read(cx).hub.link_receipts.get(url));
            busy |= receipt.is_some_and(|s| s == "Saving…");
            retry |= receipt.is_some_and(|s| s == "Retry");
            targets.insert(url.to_owned(), self.saved(url, cx));
        }
        let multiple = targets.len() > 1;
        let remove = !targets.is_empty() && targets.values().all(Option::is_some);
        let label = match (busy, retry, multiple, remove) {
            (true, ..) => "Updating…",
            (_, true, ..) => "Retry",
            (_, _, true, true) => "Clear saved",
            (_, _, true, false) => "Save collection",
            (_, _, _, true) => "Saved",
            _ => "Save",
        };
        let hint = if remove {
            "Remove saved links from Library"
        } else {
            "Save to Library"
        };
        let reply = self.reply.cloned();
        Button::new(key)
            .small()
            .icon(if busy {
                Glyph::Clock
            } else if retry {
                Glyph::RotateCcw
            } else if remove {
                Glyph::Check
            } else {
                Glyph::Bookmark
            })
            .when(!compact, |b| b.label(label))
            .when(compact, |b| {
                b.rounded_full()
                    .size(px(29.))
                    .bg(if remove {
                        gpui::rgb(0xe9f2ff)
                    } else {
                        gpui::rgba(0x18181ac9)
                    })
                    .text_color(gpui::rgb(if remove { 0x1868cf } else { 0xeeeeee }))
            })
            .tooltip(hint)
            .accessibility_label(hint)
            .disabled(
                busy || targets.is_empty() || reply.as_ref().is_none_or(|r| r.message.is_none()),
            )
            .on_click(move |_, w, cx| {
                cx.stop_propagation();
                let Some(reply) = reply.clone() else { return };
                let targets = targets.clone();
                let confirm = remove.then(|| {
                    w.prompt(
                        PromptLevel::Warning,
                        "Remove saved links from Library?",
                        Some(&targets.keys().cloned().collect::<Vec<_>>().join("\n")),
                        &["Cancel", "Remove"],
                        cx,
                    )
                });
                w.spawn(cx, async move |cx| {
                    if let Some(answer) = confirm
                        && answer.await.ok() != Some(1)
                    {
                        return;
                    }
                    let _ = reply.owner.update_in(cx, |ws, w, cx| {
                        for (url, id) in targets {
                            if remove || id.is_none() {
                                reply.change_bookmark(url, id.as_deref(), ws, w, cx)
                            }
                        }
                    });
                })
                .detach()
            })
    }
}

fn heading(name: &Option<String>, default: &str, detail: String, size: f32) -> Div {
    stack()
        .gap(px(4.))
        .line_height(px(size * 1.18))
        .flex_1()
        .min_w(px(128.))
        .child(strong(name.clone().unwrap_or_else(|| default.into())).text_size(px(size)))
        .child(muted(detail).line_height(px(15.)))
}
fn footer() -> Div {
    row()
        .border_t_1()
        .border_color(color(0x39393b, BORDER))
        .pt(px(11.))
        .justify_between()
}
fn host(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|s| s.trim_start_matches("www.").to_owned())
        })
        .unwrap_or_default()
}
fn photo(image: Option<Arc<Image>>, index: usize, fit: ObjectFit) -> Div {
    photo_with_svg(image, None, index, fit)
}

fn photo_with_svg(
    image: Option<Arc<Image>>,
    svg_fallback: Option<Arc<RenderImage>>,
    index: usize,
    fit: ObjectFit,
) -> Div {
    let (a, b) = [
        (0x414d70, 0x202634),
        (0x64554d, 0x332923),
        (0x405c58, 0x1d302f),
    ][index % 3];
    div()
        .relative()
        .overflow_hidden()
        .bg(linear_gradient(
            145.,
            linear_color_stop(gpui::rgb(a), 0.),
            linear_color_stop(gpui::rgb(b), 1.),
        ))
        .child(match (image, svg_fallback) {
            (Some(im), _) => div()
                .absolute()
                .inset_0()
                .debug_selector(move || format!("media-photo-{index}"))
                .child(img(im).size_full().object_fit(fit)),
            (None, Some(svg)) => div()
                .absolute()
                .inset_0()
                .debug_selector(move || format!("media-svg-{index}"))
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .p(px(14.))
                        .pt(px(28.))
                        .pb(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(img(svg).size_full().object_fit(ObjectFit::Contain)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(10.))
                        .bottom(px(8.))
                        .px(px(6.))
                        .py(px(1.5))
                        .rounded_md()
                        .bg(gpui::rgba(0x12131888))
                        .text_size(px(10.))
                        .text_color(gpui::rgba(0xffffffb8))
                        .child("Illustration"),
                ),
            (None, None) => div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(hig::icon(Glyph::Image, 0xffffff, 32.).opacity(0.55)),
        })
}

// A neutral backdrop or a transparent margin should not overwhelm the
// color of the product. Bin a small sample by hue, then soften the winner.
fn product_tint(image: &image::RgbaImage) -> Option<(u32, u32)> {
    let mut bins = [[0u32; 4]; 64];
    let mut opaque = 0;
    for pixel in image.pixels().step_by((image.len() / 4 / 4096).max(1)) {
        let [r, g, b, a] = pixel.0;
        if a < 150 {
            continue;
        }
        opaque += 1;
        if r.max(g).max(b) - r.min(g).min(b) < 24 {
            continue;
        }
        let i = ((r >> 6) << 4) | ((g >> 6) << 2) | (b >> 6);
        let sum = &mut bins[i as usize];
        for (channel, value) in sum.iter_mut().zip([r, g, b, 1]) {
            *channel += u32::from(value);
        }
    }
    let [r, g, b, count] = bins.into_iter().max_by_key(|v| v[3])?;
    // Ignore small accents such as a gold connector on an otherwise neutral GPU.
    if count == 0 || count * 20 < opaque {
        return None;
    }
    let blend = |base: u32, percent: u32| {
        [r, g, b].into_iter().fold(0, |color, c| {
            (color << 8) | (base + (c / count) * percent / 100)
        })
    };
    Some((blend(40, 30), blend(24, 11)))
}

fn product_backdrop(image: &Arc<Image>, w: &mut Window, cx: &mut App) -> Option<(u32, u32)> {
    let image = image.clone();
    let tint = w.use_keyed_state(("product-tint", image.id as usize), cx, |w, cx| {
        // All chat photos are already bounded thumbnails from the preview API.
        let compute = cx.background_executor().spawn(async move {
            let pixels = image::load_from_memory_with_format(&image.bytes, image::ImageFormat::Png)
                .ok()?
                .into_rgba8();
            product_tint(&pixels)
        });
        cx.spawn_in(w, async move |slot, cx| {
            if let Some(colors) = compute.await {
                let _ = slot.update_in(cx, |tint, _, cx| {
                    *tint = Some(colors);
                    cx.notify();
                });
            }
        })
        .detach();
        None
    });
    *tint.read(cx)
}

fn spec(text: &str) -> (&str, &str) {
    text.split_once(": ")
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .unwrap_or(("", text))
}

pub(super) fn products(
    base: Div,
    v: &cards::RbProductSpec,
    state: &Entity<State>,
    reply: Option<&Reply>,
    w: &mut Window,
    cx: &mut App,
    width: f32,
) -> Div {
    let media = Media::new(reply, w, cx);
    let compact = width <= 660.;
    let compare = state.read(cx).large;
    let notes = state.read(cx).expanded == Some(true);
    let count = v.items.len();
    let mut detail = format!("{count} product{}", if count == 1 { "" } else { "s" });
    if let Some(sub) = &v.subtitle {
        detail.push_str(" · ");
        detail.push_str(sub)
    }
    let switches = row()
        .gap(px(2.))
        .p(px(3.))
        .bg(color(0x1a1a1b, hig::SUNKEN))
        .rounded(px(9.))
        .border_1()
        .border_color(color(0x373739, BORDER))
        .children(
            ["Gallery", "Compare"]
                .into_iter()
                .enumerate()
                .map(|(i, t)| {
                    let selected = compare == (i == 1);
                    chip(("product-mode", i), t, false, state, move |s| {
                        s.large = i == 1
                    })
                    .ghost()
                    .icon(if i == 0 {
                        Glyph::Columns2
                    } else {
                        Glyph::Table
                    })
                    .when(selected, |b| b.bg(color(0x404042, hig::SELECTED)))
                    .debug_selector(move || format!("product-mode-{i}"))
                }),
        );
    let mut list = div()
        .id("product-strip")
        .flex()
        .w_full()
        .min_w_0()
        .gap(px(11.))
        .overflow_x_scroll();
    let columns = count.min(3) as f32;
    let card_w = if compact {
        if compare {
            (width * 0.46).clamp(150., 260.)
        } else {
            (width * 0.68).min(260.)
        }
    } else {
        (width - 32. - 11. * (columns - 1.)) / columns
    };
    let mut saved = 0;
    for (i, item) in v.items.iter().enumerate() {
        let link = item.url.as_deref();
        let (image, svg_fallback) = match media.picture_state(item.image.as_deref(), link, w, cx) {
            PictureState::Ready(im, _) => (Some(im), None),
            PictureState::Loading => (None, None),
            PictureState::Failed => (
                None,
                item.svg
                    .as_deref()
                    .and_then(|src| illustration::product_svg(src, w, cx)),
            ),
        };
        let has_photo = image.is_some();
        let has_art = has_photo || svg_fallback.is_some();
        let tint = image.as_ref().and_then(|im| product_backdrop(im, w, cx));
        let mut art = photo_with_svg(image, svg_fallback, i, ObjectFit::Contain)
            .when_some(tint, |d, (a, b)| {
                d.bg(linear_gradient(
                    145.,
                    linear_color_stop(gpui::rgb(a), 0.),
                    linear_color_stop(gpui::rgb(b), 1.),
                ))
            })
            .w_full()
            .flex_none()
            .rounded_t(px(12.))
            .h(px((card_w - 2.) / if compare { 1.8 } else { 1.36 }));
        if has_photo && let Some(url) = item.image.as_deref().filter(|u| safe_link(u)) {
            let url = url.to_owned();
            art = art.child(
                div()
                    .id(("zoom", i))
                    .absolute()
                    .inset_0()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            );
        }
        if !(compact && compare)
            && let Some(tag) = &item.badge
        {
            art = art.child(
                strong(tag.clone())
                    .absolute()
                    .left(px(11.))
                    .top(px(12.))
                    .right(px(42.))
                    .text_size(px(11.))
                    .text_color(gpui::rgb([0xb6d1ff, 0xffd1aa, 0xa2e7d1][i % 3]))
                    .when(has_art, |d| {
                        d.bg(gpui::rgba(0x12131877)).rounded_md().px_1()
                    }),
            );
        }
        if let Some(url) = link.or(item.image.as_deref()) {
            saved += usize::from(media.saved(url, cx).is_some());
            art = art.child(
                div().absolute().top(px(10.)).right(px(10.)).child(
                    media
                        .bookmark(("save-product", i), std::iter::once(url), true, cx)
                        .debug_selector(move || format!("product-bookmark-{i}")),
                ),
            );
        }
        let mut content = stack()
            .flex_grow_1()
            .p(px(if compact && compare { 10. } else { 14. }))
            .gap(px(4.))
            .children(item.brand.clone().map(|b| muted(b).text_size(px(11.))))
            .child(
                strong(item.name.clone())
                    .text_size(px(if compact && compare { 14. } else { 16. }))
                    .when(compare, |d| d.min_h(px(38.))),
            )
            .children(
                item.rating
                    .clone()
                    .map(|rating| muted(format!("★ {rating}")).text_color(rgb(hig::ORANGE))),
            );
        if compare {
            content = content.children(item.specs.iter().enumerate().map(|(n, text)| {
                let (k, value) = spec(text);
                stack()
                    .gap_1()
                    .mt(px(6.))
                    .border_b_1()
                    .border_color(color(0x414144, BORDER))
                    .pb_2()
                    .debug_selector(move || format!("spec-{i}-{n}"))
                    .when(!k.is_empty(), |d| {
                        d.child(muted(k.to_owned()).text_size(px(11.)))
                    })
                    .child(
                        div()
                            .min_h(px(22.))
                            .text_size(px(13.))
                            .child(value.to_owned()),
                    )
            }));
        } else {
            let short = item
                .specs
                .iter()
                .take(2)
                .map(|s| spec(s).1)
                .collect::<Vec<_>>();
            content = content
                .when(!short.is_empty(), |d| {
                    d.child(muted(short.join(" · ")).mb(px(10.)))
                })
                .children(
                    item.description
                        .clone()
                        .map(|d| div().text_size(px(13.)).line_height(px(19.5)).child(d)),
                );
        }
        content = content
            .child(div().flex_grow_1().min_h(px(10.)))
            .children(
                item.price
                    .clone()
                    .map(|p| strong(p).text_size(px(if compact && compare { 16. } else { 19. }))),
            )
            .children(
                item.msrp
                    .as_ref()
                    .map(|p| muted(format!("{p} MSRP")).text_size(px(11.))),
            )
            .when_some(link.filter(|u| safe_link(u)), |d, u| {
                let url = u.to_owned();
                d.child(
                    Button::new(("offers", i))
                        .mt(px(10.))
                        .w_full()
                        .h(px(35.))
                        .bg(color(0x39393c, hig::HOVER))
                        .border_color(color(0x49494d, BORDER))
                        .text_size(px(13.))
                        .label("View offers ↗")
                        .tooltip(host(&url))
                        .accessibility_label(format!("View {} on {}", item.name, host(&url)))
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                )
            });
        list = list.child(
            stack()
                .when(compact || count > 3, |d| d.w(px(card_w)).flex_none())
                .when(!compact && count <= 3, |d| d.flex_1())
                .gap_0()
                .rounded(px(13.))
                .overflow_hidden()
                .border_1()
                .border_color(color(0x414144, BORDER))
                .bg(color(0x2d2d2f, hig::RAISED))
                .hover(|d| d.border_color(color(0x626266, hig::BLUE)))
                .debug_selector(move || format!("product-{i}"))
                .child(art)
                .child(content),
        );
    }
    let prices = chip("prices", "About these prices", false, state, move |s| {
        s.expanded = Some(!notes)
    })
    .icon(Glyph::Info)
    .ghost()
    .text_size(px(12.))
    .text_color(rgb(MUTED));
    let header = row()
        .when(width < 480., |d| d.flex_col().items_start())
        .child(
            heading(
                &v.title,
                "Products",
                detail,
                if compact { 16. } else { 17. },
            )
            .when(width < 480., |d| d.flex_none().w_full()),
        )
        .child(switches);
    base.child(header)
        .child(style::contain_scroll("scroll-product-strip", list))
        .child(footer().child(prices).when(saved>0, |d| d.child(muted(format!("{saved} saved")))))
        .when(notes, |d| d.child(muted("Prices and MSRP are from this reply. Check the retailer for current pricing and availability.".into())))
}

pub(super) fn gallery(
    base: Div,
    v: &cards::RbGallerySpec,
    state: &Entity<State>,
    reply: Option<&Reply>,
    w: &mut Window,
    cx: &mut App,
    _width: f32,
) -> Div {
    if let Some(reply) = reply
        && state.read(cx).expanded != Some(true)
    {
        // The server's choice for a settled reply stands in for the
        // authored gallery: its photos, in its order, or just the links.
        if let Some(served) = reply.served(cx) {
            let images = served::selected(&served, w, cx);
            if !images.is_empty() {
                return base.child(served_gallery(reply, images, Some(v), w, cx));
            }
            return base.child(gallery_links(v, state));
        }
        if let Some(context) = &reply.photos {
            if context.plan.gallery_limit() > 0 {
                let previews = reply.previews(w, cx);
                let images = topic_images::select(reply, "", Some(v), &previews, w, cx);
                if !images.is_empty() {
                    return base.child(topic_gallery(reply, previews, images, Some(v), w, cx));
                }
            }
            return base.child(gallery_links(v, state));
        }
    }
    let media = Media::new(reply, w, cx);
    let photos = v
        .items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let picture = media.picture_state(item.image.as_deref(), item.url.as_deref(), w, cx);
            gallery::Photo {
                reserved: None,
                fit: None,
                key: index.to_string(),
                item: item.clone(),
                picture,
            }
        })
        .collect();
    let album = gallery::Album {
        layout: v.layout,
        photos,
        title: v.title.clone(),
        subtitle: v.subtitle.clone(),
        automatic: false,
    };
    base.when(state.read(cx).expanded == Some(true), |v| {
        v.child(
            chip("hide-photos", "Hide photos", false, state, |s| {
                s.expanded = None
            })
            .ghost()
            .debug_selector(|| "hide-photos".into()),
        )
    })
    .child(album.render(&media, w, cx))
}

/// Preserve publisher links even when imagery is unnecessary, duplicated or
/// unavailable. Do not fetch an unsolicited gallery just to show links.
fn gallery_links(v: &cards::RbGallerySpec, state: &Entity<State>) -> Div {
    div()
        .debug_selector(|| "gallery-links".into())
        .flex()
        .flex_wrap()
        .child(
            chip("view-photos", "View photos", false, state, |s| {
                s.expanded = Some(true)
            })
            .ghost()
            .debug_selector(|| "view-photos".into()),
        )
        .children(v.items.iter().enumerate().filter_map(|(i, item)| {
            let url = item
                .url
                .as_ref()
                .or(item.image.as_ref())
                .filter(|u| safe_link(u))?
                .clone();
            Some(
                Button::new(("photo-source", i))
                    .ghost()
                    .small()
                    .max_w_full()
                    .label(item.source.clone().unwrap_or_else(|| host(&url)))
                    .tooltip(item.caption.clone().unwrap_or_else(|| url.clone()))
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            )
        }))
}

pub(super) fn subject_photo(
    reply: Option<&Reply>,
    item: cards::RbGalleryItem,
    picture: PictureState,
    w: &mut Window,
    cx: &mut App,
) -> Div {
    let media = Media {
        reply,
        previews: Value::Null,
    };
    gallery::Album {
        layout: None,
        photos: vec![gallery::Photo {
            reserved: None,
            fit: None,
            key: "subject".into(),
            item,
            picture,
        }],
        title: None,
        subtitle: None,
        automatic: true,
    }
    .render_inner(&media, true, w, cx)
}

pub(super) fn served_gallery(
    reply: &Reply,
    photos: Vec<gallery::Photo>,
    album: Option<&cards::RbGallerySpec>,
    w: &mut Window,
    cx: &mut App,
) -> Div {
    let media = Media {
        reply: Some(reply),
        previews: Value::Null,
    };
    gallery::Album {
        photos,
        layout: album.and_then(|a| a.layout),
        title: album.and_then(|a| a.title.clone()),
        subtitle: album.and_then(|a| a.subtitle.clone()),
        automatic: album.is_none(),
    }
    .render(&media, w, cx)
}

pub(super) fn topic_gallery(
    reply: &Reply,
    previews: Value,
    images: Vec<topic_images::Selected>,
    album: Option<&cards::RbGallerySpec>,
    w: &mut Window,
    cx: &mut App,
) -> Div {
    let media = Media {
        reply: Some(reply),
        previews,
    };
    let photos = images
        .into_iter()
        .map(
            |topic_images::Selected {
                 candidate,
                 image,
                 item,
             }| {
                let source = candidate.domain();
                gallery::Photo {
                    reserved: None,
                    fit: None,
                    key: candidate.image_path,
                    picture: PictureState::Ready(image, candidate.width.zip(candidate.height)),
                    item: item.unwrap_or_else(|| cards::RbGalleryItem {
                        url: Some(candidate.source_url),
                        image: None,
                        caption: Some(candidate.title).filter(|t| !t.trim().is_empty()),
                        source: Some(source),
                    }),
                }
            },
        )
        .collect();
    gallery::Album {
        layout: album.and_then(|v| v.layout),
        photos,
        title: album.and_then(|v| v.title.clone()),
        subtitle: album.and_then(|v| v.subtitle.clone()),
        automatic: album.is_none(),
    }
    .render(&media, w, cx)
}

fn timestamp(n: i64) -> String {
    format!("{}:{:02}", n / 60, n % 60)
}

// Use the current message's other timestamped links and chapter labels from
// its cached video description. A preview never fetches arbitrary URLs.
fn chapters(v: &cards::RbRecommendCard, previews: &Value, description: &str) -> Vec<(i64, String)> {
    let Some(id) = &v.youtube_video_id else {
        return Vec::new();
    };
    let mut times = std::collections::BTreeMap::new();
    times.insert(0, String::new());
    if let Some(at) = v.youtube_moment_seconds {
        times.insert(at, String::new());
    }
    for row in previews["previews"].as_array().into_iter().flatten() {
        if let Some(url) = row["url"].as_str()
            && let Some(other) = cards::parse_rb_recommend(url.into())
            && other.youtube_video_id.as_ref() == Some(id)
            && let Some(at) = other.youtube_moment_seconds
        {
            times.insert(at, String::new());
        }
    }
    for moment in description
        .lines()
        .take(100)
        .filter_map(cards::video_moment)
        .chain(v.moments.iter().cloned())
    {
        times.insert(moment.seconds, moment.label);
    }
    times.retain(|at, _| *at <= 604800 && v.duration_seconds.is_none_or(|end| *at < end));
    times.into_iter().collect()
}

pub(super) fn recommend(
    base: Div,
    v: &cards::RbRecommendCard,
    state: &Entity<State>,
    reply: Option<&Reply>,
    w: &mut Window,
    cx: &mut App,
    width: f32,
) -> Div {
    use vesper_client_chat::chat::cards::cc_chat_recommend_summarize_prompt;
    if !safe_link(&v.url) {
        return base.child(v.note.clone()).child(muted(v.url.clone()));
    }
    let media = Media::new(reply, w, cx);
    let meta = media.meta(&v.url);
    let site = meta["site"]
        .as_str()
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| host(&v.url));
    let title = meta["title"]
        .as_str()
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    let site = if let Some(duration) = v.duration_seconds {
        format!("{site} · {}", timestamp(duration))
    } else {
        site
    };
    let video = v.youtube_video_id.is_some();
    let picture = media.picture_state(None, Some(&v.url), w, cx);
    let (image, image_dims) = match picture {
        PictureState::Ready(im, dims) => (Some(im), dims),
        PictureState::Loading | PictureState::Failed => (None, None),
    };
    let chapters = chapters(
        v,
        &media.previews,
        meta["description"].as_str().unwrap_or_default(),
    );

    let selected = state
        .read(cx)
        .cursor
        .and_then(|i| {
            chapters
                .iter()
                .find(|(t, _)| *t == i as i64)
                .map(|(t, _)| *t)
        })
        .or(v.youtube_moment_seconds)
        .filter(|t| *t <= 604800 && v.duration_seconds.is_none_or(|n| *t < n))
        .unwrap_or(0);
    let watch = v
        .youtube_video_id
        .as_deref()
        .map(|id| video::moment_url(id, selected))
        .unwrap_or_else(|| v.url.clone());
    let mut base = base;
    if let Some(id) = v.youtube_video_id.as_deref() {
        base = video::Video {
            id,
            selected,
            image,
            chapters,
            title: title.clone(),
            publisher: site.clone(),
        }
        .render(base, reply, state, w, cx);
    } else if image.is_some() {
        let url = watch.clone();
        let box_h = (width * 0.52).clamp(158., 320.);
        let box_ratio = (width.max(280.) / box_h).max(1.);
        let fit =
            image_dims
                .filter(|&(x, y)| x > 0 && y > 0)
                .map_or(ObjectFit::Contain, |(x, y)| {
                    let r = x as f32 / y as f32;
                    if r < box_ratio * 0.75 || r > box_ratio * 1.35 {
                        ObjectFit::Contain
                    } else {
                        ObjectFit::Cover
                    }
                });
        base = base.child(
            photo(image, 0, fit)
                .id("preview")
                .cursor_pointer()
                .h(px(box_h))
                .rounded(px(11.))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    cx.open_url(&url)
                }),
        );
    }
    let prompt = cc_chat_recommend_summarize_prompt(watch.clone(), title.clone(), video);
    base.child(
        row()
            .child(heading(
                &title,
                if video {
                    "Watch on YouTube"
                } else {
                    "Recommended reading"
                },
                site,
                19.,
            ))
            .child(media.bookmark(
                "save-recommendation",
                std::iter::once(v.url.as_str()),
                false,
                cx,
            )),
    )
    .child(v.note.clone())
    .child(
        footer()
            .justify_start()
            .children(reply.map(|r| {
                r.bind(
                    Button::new("summary")
                        .small()
                        .label("Draft summary request"),
                    prompt,
                )
            }))
            .child(div().flex_1())
            .child(plans::external(
                "open",
                if video {
                    "Open on YouTube"
                } else {
                    "Open link"
                },
                &watch,
            )),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn product_tint_ignores_backdrops_and_transparency() {
        let mut pixels = image::RgbaImage::from_pixel(10, 10, image::Rgba([245, 245, 245, 255]));
        pixels.put_pixel(0, 0, image::Rgba([255, 0, 0, 0]));
        assert_eq!(product_tint(&pixels), None);
        pixels.put_pixel(1, 0, image::Rgba([0, 100, 220, 255]));
        assert_eq!(product_tint(&pixels), None);
        for x in 2..8 {
            pixels.put_pixel(x, 0, image::Rgba([0, 100, 220, 255]));
        }
        let (light, dark) = product_tint(&pixels).unwrap();
        assert!(light > dark && (light & 255) > (light >> 16));
    }
    #[test]
    fn chapters_merge_same_video_links_and_skip_invalid_timestamps() {
        let video = cards::parse_rb_recommend("https://youtu.be/abcdefghijk?t=154".into()).unwrap();
        let previews = serde_json::json!({"previews":[
            {"url":"https://www.youtube.com/watch?v=abcdefghijk&t=318"},
            {"url":"https://youtu.be/otherfilm01?t=60"}]});
        assert_eq!(
            chapters(
                &video,
                &previews,
                "0:00 Amber\n2:34 Blue hour\n1:85 Bad time\n2026 film"
            ),
            [
                (0, "Amber".into()),
                (154, "Blue hour".into()),
                (318, String::new())
            ]
        );
    }
}

fn parse_aspect(aspect: &str) -> (u32, u32) {
    match aspect {
        "portrait" | "2:3" => (2, 3),
        "3:4" => (3, 4),
        "4:3" => (4, 3),
        "3:2" => (3, 2),
        "wide" | "16:9" => (16, 9),
        _ => (1, 1),
    }
}

fn parse_fit(fit: &str) -> Option<gallery::PhotoFit> {
    match fit {
        "cover" => Some(gallery::PhotoFit::Cover),
        "contain" => Some(gallery::PhotoFit::Contain),
        _ => None,
    }
}

/// Reserve the target frame while catalog/@data binding is still in flight on
/// a live turn so closing the `ui` fence never flashes "Artwork unavailable".
pub(super) fn loading_image(
    title: &str,
    aspect: &str,
    fit: &str,
    w: &mut Window,
    cx: &mut App,
) -> Div {
    let media = Media {
        reply: None,
        previews: Value::Null,
    };
    let photo = gallery::Photo {
        key: format!("pending:{title}"),
        reserved: Some(parse_aspect(aspect)),
        fit: parse_fit(fit),
        item: cards::RbGalleryItem {
            image: None,
            url: None,
            caption: Some(title.into()),
            source: None,
        },
        picture: PictureState::Loading,
    };
    gallery::Album {
        layout: None,
        photos: vec![photo],
        title: None,
        subtitle: None,
        automatic: false,
    }
    .render_inner(&media, true, w, cx)
}

/// A single image uses the same authenticated cache, zoom, save and
/// conversational actions as a gallery. Keep the cover's full aspect.
pub(super) fn inline_image(
    url: &str,
    source: &str,
    title: &str,
    aspect: &str,
    fit: &str,
    reply: Option<&Reply>,
    w: &mut Window,
    cx: &mut App,
) -> Div {
    let media = Media::new(reply, w, cx);
    let picture = media.picture_state(Some(url), None, w, cx);
    let fit = parse_fit(fit);
    let reserved = if !aspect.is_empty() || !matches!(picture, PictureState::Ready(..)) {
        Some(parse_aspect(aspect))
    } else {
        None
    };
    let photo = gallery::Photo {
        key: url.to_owned(),
        reserved,
        fit,
        item: cards::RbGalleryItem {
            image: Some(url.into()),
            url: safe_link(source).then(|| source.to_owned()),
            caption: Some(title.into()),
            source: None,
        },
        picture,
    };
    gallery::Album {
        layout: None,
        photos: vec![photo],
        title: None,
        subtitle: None,
        automatic: false,
    }
    .render_inner(&media, true, w, cx)
}
