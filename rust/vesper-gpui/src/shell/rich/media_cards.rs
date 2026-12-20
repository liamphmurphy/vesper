//! Artwork and saved IDs come only from the preview of this stored assistant reply.
use super::*;
use controls::{State, chip};
use frame::color;
use gpui_kit_assets::IconName as Glyph;
use special::{row, stack, strong};

struct Media<'a> {
    reply: Option<&'a Reply>,
    previews: Value,
    width: f32,
}

enum PictureState {
    Ready(Arc<Image>),
    Loading,
    Missing,
}

impl<'a> Media<'a> {
    fn new(reply: Option<&'a Reply>, width: f32, w: &mut Window, cx: &mut App) -> Self {
        let previews = reply
            .and_then(|r| {
                let owner = r.owner.upgrade()?;
                r.current(owner.read(cx))?;
                let id = r.message.as_deref().filter(|x| briefing::identifier(x))?;
                Some(references::metadata(
                    format!("/api/v1/chat-messages/{id}/link-previews"),
                    r,
                    w,
                    cx,
                ))
            })
            .unwrap_or_default();
        Self {
            reply,
            previews,
            width,
        }
    }
    fn meta(&self, url: &str) -> &Value {
        self.previews["previews"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["url"] == url))
            .unwrap_or(&Value::Null)
    }
    fn picture(
        &self,
        image: Option<&str>,
        link: Option<&str>,
        w: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<Image>> {
        match self.picture_state(image, link, w, cx) {
            PictureState::Ready(im) => Some(im),
            PictureState::Loading | PictureState::Missing => None,
        }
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
            return PictureState::Missing;
        }
        let Some(reply) = self.reply else {
            return PictureState::Missing;
        };
        let Some(owner) = reply.owner.upgrade() else {
            return PictureState::Missing;
        };
        let ws = owner.read(cx);
        if reply.current(ws).is_none()
            || !reply.message.as_deref().is_some_and(briefing::identifier)
        {
            return PictureState::Missing;
        }
        let Some(client) = ws.client.clone() else {
            return PictureState::Missing;
        };
        let epoch = ws.account.epoch;
        if self.previews.is_null() {
            return PictureState::Loading;
        }
        let Some(path) = [image, link]
            .into_iter()
            .flatten()
            .filter(|u| safe_link(u))
            .find_map(|url| briefing::preview_path(self.meta(url)))
        else {
            return PictureState::Missing;
        };
        match briefing::preview_image_load(&client, epoch, &path, w, cx) {
            briefing::PreviewImageLoad::Ready(im, _) => PictureState::Ready(im),
            briefing::PreviewImageLoad::Loading => PictureState::Loading,
            briefing::PreviewImageLoad::Failed => PictureState::Missing,
        }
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
    let media = Media::new(reply, width, w, cx);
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
            PictureState::Ready(im) => (Some(im), None),
            PictureState::Loading => (None, None),
            PictureState::Missing => (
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
    width: f32,
) -> Div {
    let media = Media::new(reply, width, w, cx);
    let count = v.items.len();
    let selected = state.read(cx).cursor.filter(|i| *i < count);
    let header = row()
        .child(heading(
            &v.title,
            "Gallery",
            v.subtitle
                .clone()
                .unwrap_or_else(|| format!("{count} image{}", if count == 1 { "" } else { "s" })),
            if width <= 530. { 17. } else { 19. },
        ))
        .child(
            chip(
                "focus",
                if selected.is_some() { "Grid" } else { "Focus" },
                false,
                state,
                move |s| s.cursor = if selected.is_some() { None } else { Some(0) },
            )
            .icon(if selected.is_some() {
                Glyph::LayoutGrid
            } else {
                Glyph::Maximize
            })
            .debug_selector(|| "gallery-mode".into()),
        );
    let mut base = base.child(header);
    let frame = |i: usize, hero: bool, w: &mut Window, cx: &mut App| {
        let item = &v.items[i];
        let url = item
            .url
            .as_deref()
            .or(item.image.as_deref())
            .unwrap_or_default();
        let image = media.picture(item.image.as_deref(), item.url.as_deref(), w, cx);
        let label = item.caption.clone().unwrap_or_else(|| host(url));
        let state = state.clone();
        photo(image, i, ObjectFit::Cover)
            .id(("frame", i))
            .size_full()
            .cursor_pointer()
            .debug_selector(move || format!("frame-{i}"))
            .on_click(move |_, _, cx| {
                state.update(cx, |s, cx| {
                    s.cursor = Some(i);
                    cx.notify()
                })
            })
            .child(
                stack()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .gap_0()
                    .px(px(13.))
                    .pb(px(12.))
                    .pt(px(38.))
                    .text_color(gpui::rgb(0xffffff))
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(gpui::rgba(0x10162500), 0.),
                        linear_color_stop(gpui::rgba(0x101625d9), 1.),
                    ))
                    .child(
                        strong(label)
                            .text_size(px(if hero { 19. } else { 14. }))
                            .truncate(),
                    )
                    .children(
                        item.source
                            .clone()
                            .map(|t| div().text_size(px(11.)).truncate().child(t)),
                    ),
            )
            .when(media.saved(url, cx).is_some(), |d| {
                d.child(
                    div()
                        .absolute()
                        .right_2()
                        .top_2()
                        .rounded_full()
                        .p_2()
                        .bg(gpui::rgba(0x10121991))
                        .child(hig::icon(Glyph::Bookmark, 0xffffff, 16.)),
                )
            })
    };
    if let Some(i) = selected {
        let item = &v.items[i];
        let image = media.picture(item.image.as_deref(), item.url.as_deref(), w, cx);
        let saved = item.url.as_deref().or(item.image.as_deref());
        return base
            .child(
                photo(image, i, ObjectFit::Contain)
                    .rounded(px(11.))
                    .h(px((width * 0.49).clamp(200., 370.)))
                    .debug_selector(move || format!("focused-{i}")),
            )
            .child(
                footer()
                    .child(heading(
                        &item.caption,
                        "Image",
                        format!(
                            "{}{} of {count}",
                            item.source
                                .as_ref()
                                .map(|s| format!("{s} · "))
                                .unwrap_or_default(),
                            i + 1
                        ),
                        14.,
                    ))
                    .children(
                        item.url
                            .as_ref()
                            .map(|u| plans::external("credit", "Source", u)),
                    )
                    .children(
                        item.image
                            .as_ref()
                            .map(|u| plans::external("image", "Open image", u)),
                    )
                    .child(media.bookmark("save", saved.into_iter(), false, cx))
                    .when(count > 1, |d| {
                        d.child(
                            chip("back", "‹", false, state, move |s| {
                                s.cursor = Some((i + count - 1) % count)
                            })
                            .accessibility_label("Previous image"),
                        )
                        .child(
                            chip("next", "›", false, state, move |s| {
                                s.cursor = Some((i + 1) % count)
                            })
                            .accessibility_label("Next image")
                            .debug_selector(|| "gallery-next".into()),
                        )
                    }),
            );
    }
    for start in (0..count).step_by(3) {
        let n = (count - start).min(3);
        let vertical = width <= 500. && n == 3;
        let h = if vertical {
            300.
        } else {
            (media.width * 0.47).clamp(228., 350.)
        };
        let mut album = div()
            .flex()
            .w_full()
            .h(px(h))
            .rounded(px(11.))
            .overflow_hidden()
            .gap(px(5.))
            .when(vertical, |d| d.flex_col())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(frame(start, true, w, cx)),
            );
        if n > 1 {
            album = album.child(
                div()
                    .flex()
                    .min_h_0()
                    .min_w_0()
                    .gap(px(5.))
                    .when(vertical, |d| d.h(relative(0.35)))
                    .when(!vertical, |d| {
                        d.flex_col().w(relative(if n == 2 { 0.5 } else { 0.366 }))
                    })
                    .children((start + 1..start + n).map(|i| {
                        div()
                            .min_h_0()
                            .min_w_0()
                            .flex_1()
                            .child(frame(i, false, w, cx))
                    })),
            );
        }
        base = base.child(album);
    }
    let urls = || {
        v.items
            .iter()
            .filter_map(|it| it.url.as_deref().or(it.image.as_deref()))
    };
    let saved = urls().filter(|url| media.saved(url, cx).is_some()).count();
    base.child(
        footer()
            .child(muted(format!("{saved} of {count} saved")))
            .child(media.bookmark("album-save", urls(), false, cx)),
    )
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
    for line in description.lines().take(100) {
        let Some((stamp, title)) = line.trim().split_once(char::is_whitespace) else {
            continue;
        };
        let Ok(parts) = stamp
            .split(':')
            .map(str::parse::<u32>)
            .collect::<Result<Vec<_>, _>>()
        else {
            continue;
        };
        let seconds = match parts.as_slice() {
            [m, s] if *s < 60 => i64::from(*m) * 60 + i64::from(*s),
            [h, m, s] if *m < 60 && *s < 60 => {
                i64::from(*h) * 3600 + i64::from(*m) * 60 + i64::from(*s)
            }
            _ => continue,
        };
        times.insert(
            seconds,
            title
                .trim_start_matches([' ', '-', '–', '—'])
                .chars()
                .take(48)
                .collect(),
        );
    }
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
    let media = Media::new(reply, width, w, cx);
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
    let video = v.youtube_video_id.is_some();
    let image = media.picture(None, Some(&v.url), w, cx);
    let open = state.read(cx).expanded == Some(true);
    let chapters = chapters(
        v,
        &media.previews,
        meta["description"].as_str().unwrap_or_default(),
    );
    let has_chapters = chapters.len() > 1;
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
        .unwrap_or(0);
    let watch = match &v.youtube_video_id {
        Some(id) if Some(selected) != v.youtube_moment_seconds && chapters.len() > 1 => {
            format!("https://www.youtube.com/watch?v={id}&t={selected}s")
        }
        _ => v.url.clone(),
    };
    let mut base = base;
    if image.is_some() || video {
        let url = watch.clone();
        let toggle = has_chapters;
        let state = state.clone();
        base = base.child(
            photo(image, 0, ObjectFit::Cover)
                .id("preview")
                .cursor_pointer()
                .h(px((width * 0.33).clamp(158., 250.)))
                .rounded(px(11.))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    if toggle {
                        state.update(cx, |s, cx| {
                            s.expanded = Some(!open);
                            cx.notify();
                        });
                    } else {
                        cx.open_url(&url)
                    }
                })
                .when(video, |d| {
                    d.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .justify_center()
                            .items_center()
                            .child(div().rounded_full().p_3().bg(gpui::rgba(0x15151ba6)).child(
                                hig::icon(if open { Glyph::X } else { Glyph::Play }, 0xffffff, 24.),
                            )),
                    )
                })
                .children(video.then(|| {
                    strong(format!("Preview from {}", timestamp(selected)))
                        .absolute()
                        .left_3()
                        .bottom_3()
                        .bg(gpui::rgba(0x101219bb))
                        .rounded_md()
                        .p_1()
                        .text_color(gpui::rgb(0xffffff))
                })),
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
    .when(open, |d| {
        d.child(
            row().children(chapters.into_iter().enumerate().map(|(i, (t, title))| {
                chip(
                    ("moment", i),
                    format!("{} {title}", timestamp(t)).trim().to_owned(),
                    t == selected,
                    state,
                    move |s| s.cursor = Some(t as usize),
                )
                .debug_selector(move || format!("chapter-{t}"))
            })),
        )
    })
    .child(
        footer()
            .justify_start()
            .when(has_chapters, |d| {
                d.child(
                    chip(
                        "moments",
                        if open {
                            "Hide chapters"
                        } else {
                            "Preview chapters"
                        },
                        true,
                        state,
                        move |s| s.expanded = Some(!open),
                    )
                    .debug_selector(|| "chapter-toggle".into()),
                )
            })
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
                if video { "Watch" } else { "Open link" },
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
