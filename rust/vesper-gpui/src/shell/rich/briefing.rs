//! Editorial cards. Web media is resolved only by the stored assistant message's
//! preview endpoint. Neither the publisher nor a model-supplied API path is fetched.
use super::*;
use controls::State;
use gpui_kit_assets::IconName as Glyph;
use interactive::briefing::{RbBriefing, RbBriefingItem as Story, RbBriefingLayout as Layout};
use special::{stack, strong, title};
use vesper_transport::Method;

pub(super) fn accent(token: Option<&str>) -> u32 {
    match token.unwrap_or_default() {
        "blue" => 0x2684ff,
        "indigo" => 0x6366f1,
        "purple" => 0xa855f7,
        "teal" => 0x14b8a6,
        "green" | "positive" => 0x22c55e,
        "amber" | "warning" => 0xf59e0b,
        "orange" => 0xf97316,
        "red" | "negative" => 0xef4444,
        "pink" => 0xec4899,
        "slate" | "gray" => 0x64748b,
        value => value
            .strip_prefix('#')
            .filter(|s| s.len() == 6)
            .and_then(|s| u32::from_str_radix(s, 16).ok())
            .unwrap_or_else(|| palette::raw(hig::BLUE)),
    }
}

pub(super) fn identifier(s: &str) -> bool {
    !s.is_empty() && s.len() <= 80 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub(super) fn picture(story: &Story, previews: &Value, meta: &[Value]) -> Option<String> {
    if let Some(raw) = &story.image
        && !safe_link(raw)
    {
        return replies::picture_path(raw, meta);
    }
    let rows = previews["previews"].as_array()?;
    // The server keys a redirect by the original URL. Prefer explicit artwork.
    [story.image.as_deref(), story.url.as_deref()]
        .into_iter()
        .flatten()
        .filter(|url| safe_link(url))
        .find_map(|url| {
            let row = rows.iter().find(|p| p["url"] == url)?;
            preview_path(row)
        })
}

pub(super) fn preview_path(row: &Value) -> Option<String> {
    let id = row["image_url"]
        .as_str()?
        .strip_prefix("/api/v1/link-previews/")?
        .strip_suffix("/image")?;
    identifier(id).then(|| format!("/api/v1/link-previews/{id}/image"))
}

// Scope requests and decoded artwork to the authenticated row, card and account.
// A stable key prevents repeat requests on redraw, including failed lookups.
struct Artwork {
    client: crate::live::Client,
    epoch: u64,
    paths: Vec<Option<String>>,
}

impl Artwork {
    fn resolve(v: &RbBriefing, reply: &Reply, window: &mut Window, cx: &mut App) -> Option<Self> {
        let owner = reply.owner.upgrade()?;
        let ws = owner.read(cx);
        let client = ws.client.clone()?;
        let epoch = ws.account.epoch;
        let id = reply.message.as_deref().filter(|id| identifier(id))?;
        reply.current(ws)?;
        let web = v.items.iter().any(|s| {
            s.image
                .as_ref()
                .or(s.url.as_ref())
                .is_some_and(|u| safe_link(u))
        });
        let previews = web.then(|| {
            window.use_keyed_state(format!("briefing-{epoch}-{id}"), cx, |w, cx| {
                let rx = client.request(
                    Method::GET,
                    format!("/api/v1/chat-messages/{id}/link-previews"),
                    None,
                );
                cx.spawn_in(w, async move |this, cx| {
                    if let Ok(Ok(data)) = rx.recv().await {
                        let _ = this.update_in(cx, |value, _, cx| {
                            *value = data;
                            cx.notify();
                        });
                    }
                })
                .detach();
                Value::Null
            })
        });
        let data = previews.as_ref().map_or(&Value::Null, |p| p.read(cx));
        let meta = &reply.current(owner.read(cx))?.meta;
        let paths = v.items.iter().map(|s| picture(s, data, meta)).collect();
        Some(Self {
            client,
            epoch,
            paths,
        })
    }

    fn image(&self, index: usize, window: &mut Window, cx: &mut App) -> Option<Arc<Image>> {
        let path = self.paths[index].as_ref()?;
        preview_image(&self.client, self.epoch, path, window, cx)
    }
}
#[derive(Clone)]
pub(super) enum PreviewImageLoad {
    Loading,
    Ready(Arc<Image>, Option<(u32, u32)>),
    Failed,
}

pub(super) fn preview_image_load(
    client: &crate::live::Client,
    epoch: u64,
    path: &str,
    window: &mut Window,
    cx: &mut App,
) -> PreviewImageLoad {
    let key = format!("preview-image-{epoch}-{path}");
    let data = window.use_keyed_state(key, cx, |w, cx| {
        let rx = client.preview(path.to_owned());
        cx.spawn_in(w, async move |this, cx| {
            let next = match rx.recv().await {
                Ok(Ok(crate::live::media::Preview::Png(bytes))) => {
                    let dims = vesper_client_chat::chat::topic_images::png_dimensions(&bytes);
                    PreviewImageLoad::Ready(
                        Arc::new(Image::from_bytes(ImageFormat::Png, bytes)),
                        dims,
                    )
                }
                _ => PreviewImageLoad::Failed,
            };
            let _ = this.update_in(cx, |slot, _, cx| {
                *slot = next;
                cx.notify();
            });
        })
        .detach();
        PreviewImageLoad::Loading
    });
    data.read(cx).clone()
}

pub(super) fn preview_image(
    client: &crate::live::Client,
    epoch: u64,
    path: &str,
    window: &mut Window,
    cx: &mut App,
) -> Option<Arc<Image>> {
    match preview_image_load(client, epoch, path, window, cx) {
        PreviewImageLoad::Ready(image, _) => Some(image),
        PreviewImageLoad::Loading | PreviewImageLoad::Failed => None,
    }
}

#[cfg(target_os = "macos")]
fn symbol(name: &str) -> Option<Arc<Image>> {
    use objc2_app_kit::{NSImage, NSImageSymbolConfiguration};
    use objc2_foundation::NSString;
    let icon = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    )?;
    let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(112., 0.);
    let data = icon
        .imageWithSymbolConfiguration(&config)?
        .TIFFRepresentation()?;
    Some(Arc::new(Image::from_bytes(
        ImageFormat::Tiff,
        data.to_vec(),
    )))
}

#[cfg(not(target_os = "macos"))]
fn symbol(_: &str) -> Option<Arc<Image>> {
    None
}

fn banner(
    story: &Story,
    index: usize,
    hero: bool,
    image: Option<Arc<Image>>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let tint = gpui::rgb(accent(story.accent.as_deref()));
    let white = gpui::rgb(0xffffff);
    let mut header = div()
        .rounded_t_lg()
        .relative()
        .overflow_hidden()
        .w_full()
        .flex_none()
        .h(px(if hero { 158. } else { 100. }))
        .bg(linear_gradient(
            115.,
            linear_color_stop(gpui::rgb(0x161b34), 0.),
            linear_color_stop(tint, 1.),
        ));
    if let Some(image) = image {
        header = header
            .debug_selector(move || format!("briefing-photo-{index}"))
            .child(img(image).size_full().object_fit(ObjectFit::Cover));
    } else {
        let name = story.icon.as_deref().unwrap_or("newspaper.fill");
        let icon = window.use_keyed_state(("briefing-symbol", index), cx, |_, _| symbol(name));
        let size = if hero { 72. } else { 48. };
        let mark = match icon.read(cx) {
            Some(image) => img(image.clone())
                .size(px(size))
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => {
                let glyph = match name.split('.').next().unwrap_or_default() {
                    "cpu" => Glyph::Cpu,
                    "globe" => Glyph::Globe,
                    "exclamationmark" => Glyph::TriangleAlert,
                    "moon" => Glyph::Moon,
                    _ => Glyph::Sparkles,
                };
                hig::icon(glyph, 0x18203b, size).into_any_element()
            }
        };
        header = header.child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_end()
                .pr_6()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(size + 28.))
                        .rounded_full()
                        .bg(white.opacity(0.86))
                        .child(mark),
                ),
        );
    }
    header
        .child(div().absolute().inset_0().bg(linear_gradient(
            180.,
            linear_color_stop(gpui::rgba(0x00000000), 0.45),
            linear_color_stop(gpui::rgba(0x090b20bb), 1.),
        )))
        .child(
            div()
                .absolute()
                .bottom_3()
                .left_3()
                .right_3()
                .flex()
                .items_center()
                .gap_2()
                .text_color(white)
                .text_size(px(12.))
                .child(div().flex_none().size(px(9.)).rounded_full().bg(tint))
                .children(story.tag.clone().map(|t| strong(t).truncate()))
                .children(
                    story
                        .meta
                        .clone()
                        .map(|m| div().min_w_0().truncate().child(m)),
                ),
        )
}

fn article(
    story: &Story,
    i: usize,
    hero: bool,
    header: Div,
    reply: Option<&Reply>,
    cx: &App,
) -> Div {
    let mut body = stack()
        .p_3()
        .child(strong(story.headline.clone()).text_size(px(if hero { 20. } else { 16. })))
        .children(story.summary.clone())
        .children(story.highlights.iter().map(|text| {
            div()
                .flex()
                .gap_2()
                .child(strong("•").text_color(gpui::rgb(accent(story.accent.as_deref()))))
                .child(div().flex_1().min_w_0().child(text.clone()))
        }));
    if let Some(url) = story.url.as_deref().filter(|u| safe_link(u)) {
        let label = story.source_label().unwrap_or_else(|| "Read more".into());
        let save = reply
            .and_then(|r| r.save_link(format!("save-briefing-{i}"), url, cx))
            .map(|b| b.secondary().icon(Glyph::Bookmark).rounded(px(7.)));
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .border_t_1()
                .border_color(rgb(BORDER))
                .pt_2()
                .child(div().min_w_0().flex_1().truncate().child(plans::external(
                    ("article", i),
                    &label,
                    url,
                )))
                .children(save),
        );
    } else {
        body = body.children(story.source.clone().map(muted));
    }
    stack()
        .gap_0()
        .bg(rgb(hig::CHROME))
        .rounded_lg()
        .overflow_hidden()
        .child(header)
        .child(body)
}

pub(super) fn view(
    base: Div,
    v: &RbBriefing,
    state: &Entity<State>,
    reply: Option<&Reply>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let hero = v.layout == Layout::Hero;
    let selected = state.read(cx).index.min(v.items.len().saturating_sub(1));
    let media = reply.and_then(|r| Artwork::resolve(v, r, window, cx));
    let mut cards = div().flex().flex_wrap().gap_2().min_w_0();
    for (i, story) in v.items.iter().enumerate() {
        if hero && selected != i {
            continue;
        }
        let image = media.as_ref().and_then(|a| a.image(i, window, cx));
        let header = banner(story, i, hero, image, window, cx);
        let story_card = article(story, i, hero, header, reply, cx);
        #[cfg(all(test, feature = "snapshots"))]
        let story_card = story_card.debug_selector(move || format!("briefing-card-{i}"));
        cards = cards.child(story_card.flex_basis(px(260.)).flex_grow_1());
    }
    let base = title(base, &v.title)
        .children(v.subtitle.clone().map(muted))
        .child(cards);
    if !hero || v.items.len() < 2 {
        return base;
    }
    base.child(
        div()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(v.items.iter().enumerate().map(|(i, story)| {
                let label = story.tag.as_deref().unwrap_or(&story.headline);
                let mut short = label.chars().take(14).collect::<String>();
                if short.len() < label.len() {
                    short.push('…');
                }
                let tab = controls::chip(
                    ("story", i),
                    format!("{}  {short}", i + 1),
                    selected == i,
                    state,
                    move |s| s.index = i,
                )
                .tooltip(story.headline.clone())
                .accessibility_label(story.headline.clone());
                #[cfg(all(test, feature = "snapshots"))]
                let tab = tab.debug_selector(move || format!("briefing-tab-{i}"));
                tab
            })),
    )
}
