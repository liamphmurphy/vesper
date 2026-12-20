//! Photos the control plane chose for a settled reply
//! (`chat_messages.photos`). When a message carries the payload it is the
//! whole answer: the client shows exactly those pictures and runs none of
//! its own selection. Without one (an older message, a Space, a chat without
//! web access, a reply the pass has not reached yet) `subject` and
//! `topic_images` still decide locally.
use super::*;
use briefing::PreviewImageLoad;
use vesper_client_chat::chat::photos::Seen;
use vesper_client_chat::chat::topic_images::TopicImageCandidate;

#[derive(Clone, Debug, serde::Deserialize)]
pub(super) struct ServedPhoto {
    /// The authenticated Vesper route serving the pixels.
    pub image_url: String,
    pub page_url: String,
    #[serde(default)]
    pub caption: String,
    #[serde(default)]
    pub source: String,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub profile: bool,
    #[serde(default)]
    pub seen: Seen,
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
pub(super) struct Served {
    #[serde(default)]
    pub items: Vec<ServedPhoto>,
}

pub(super) fn parse(payload: &Value) -> Option<Served> {
    payload
        .is_object()
        .then(|| serde_json::from_value(payload.clone()).ok())
        .flatten()
}

/// The payload of the stored reply at `row`, when the row shows that reply.
/// Loading it also tells the local fallback what this reply shows, so a
/// later reply without a payload won't repeat these photos.
pub(super) fn load(
    row: usize,
    text: &str,
    streaming: bool,
    w: &Window,
    cx: &App,
) -> Option<Served> {
    if streaming {
        return None;
    }
    let owner = w
        .root::<gpui_component::Root>()??
        .read(cx)
        .view()
        .clone()
        .downcast::<Workspace>()
        .ok()?;
    let ws = owner.read(cx);
    let doc = ws.pages.get(ws.visible_chat())?;
    if doc.deleted || doc.page.messages.get(row)?.body != text {
        return None;
    }
    let item = doc.items.get(row)?;
    if item.role != "assistant" {
        return None;
    }
    let served = parse(doc.meta.get(row)?.get("photos")?)?;
    if let Some(question) = doc.items[..row].iter().rev().find(|m| m.role == "user") {
        doc.card_states.photos.borrow_mut().insert(
            question.id.clone(),
            served.items.iter().map(|p| p.seen.clone()).collect(),
        );
    }
    Some(served)
}

fn picture(path: &str, w: &mut Window, cx: &mut App) -> PreviewImageLoad {
    let Some(owner) = w
        .root::<gpui_component::Root>()
        .flatten()
        .and_then(|root| root.read(cx).view().clone().downcast::<Workspace>().ok())
    else {
        return PreviewImageLoad::Failed;
    };
    let ws = owner.read(cx);
    let Some(client) = ws.client.clone() else {
        return PreviewImageLoad::Failed;
    };
    let epoch = ws.account.epoch;
    ws.media.previews.clone().image(&client, epoch, path, w, cx)
}

/// The introduction portrait, when the payload has one. A photo still
/// loading keeps its place so the text doesn't jump when it lands.
pub(super) fn profile(
    served: &Served,
    row: usize,
    w: &mut Window,
    cx: &mut App,
) -> Option<subject::Profile> {
    let photo = served.items.iter().find(|p| p.profile)?;
    let image = picture(&photo.image_url, w, cx);
    if matches!(image, PreviewImageLoad::Failed) {
        return None;
    }
    let (x, y) = (photo.width.max(1), photo.height.max(1));
    let page = photo.page_url.clone();
    let credit = div()
        .flex()
        .flex_wrap()
        .items_center()
        .min_w_0()
        .child(
            Button::new(("served-credit", row))
                .ghost()
                .small()
                .px_1()
                .max_w_full()
                .text_size(px(12.))
                .text_color(rgb(MUTED))
                .tooltip(page.clone())
                .label(format!("Photo · {}", photo.source))
                .on_click(move |_, _, cx| cx.open_url(&page)),
        );
    let item = cards::RbGalleryItem {
        url: Some(photo.page_url.clone()),
        caption: Some(photo.caption.clone()).filter(|c| !c.trim().is_empty()),
        source: Some(photo.source.clone()),
        image: None,
    };
    let view = w.with_id(format!("served-profile-{}-{row}", photo.image_url), |w| {
        if matches!(image, PreviewImageLoad::Loading) {
            return div()
                .w_full()
                .aspect_ratio((x as f32 / y as f32).clamp(0.6, 2.6))
                .min_h(px(96.))
                .max_h(px(400.))
                .rounded(px(16.))
                .bg(rgb(hig::RAISED));
        }
        media_cards::subject_photo(item, image, w, cx)
    });
    Some(subject::Profile {
        photo: view,
        credit,
        wide: x > y,
    })
}

/// The topic photos (everything but the portrait) whose pixels have loaded,
/// in the server's order.
pub(super) fn selected(served: &Served, w: &mut Window, cx: &mut App) -> Vec<topic_images::Selected> {
    served
        .items
        .iter()
        .filter(|p| !p.profile)
        .filter_map(|p| {
            let PreviewImageLoad::Ready(image, dims) = picture(&p.image_url, w, cx) else {
                return None;
            };
            let (width, height) = dims.unwrap_or((p.width, p.height));
            let caption = Some(p.caption.clone()).filter(|c| !c.trim().is_empty());
            Some(topic_images::Selected {
                candidate: TopicImageCandidate {
                    source_url: p.page_url.clone(),
                    image_path: p.image_url.clone(),
                    title: p.caption.clone(),
                    site: p.source.clone(),
                    width: Some(width),
                    height: Some(height),
                },
                image,
                item: Some(cards::RbGalleryItem {
                    url: Some(p.page_url.clone()),
                    image: None,
                    caption,
                    source: Some(p.source.clone()),
                }),
            })
        })
        .collect()
}

/// The strip above a reply that has no gallery fence of its own.
pub(super) fn strip(
    served: &Served,
    row: usize,
    reply: &Reply,
    w: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let images = selected(served, w, cx);
    if images.is_empty() {
        return None;
    }
    let previews = reply.previews(w, cx);
    let key = reply.message.clone().unwrap_or_default();
    Some(
        w.with_id(format!("served-photos-{key}-{row}"), |w| {
            media_cards::topic_gallery(reply, previews, images, None, w, cx).into_any_element()
        }),
    )
}
