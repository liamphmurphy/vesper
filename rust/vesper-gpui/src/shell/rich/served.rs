//! Photos the control plane chose for a settled reply
//! (`chat_messages.photos`). When a message carries the payload it is the
//! whole answer: the client shows exactly those pictures and runs none of
//! its own selection. Without one (an older message, a Space, a chat without
//! web access, a reply the pass has not reached yet) `subject` and
//! `topic_images` still decide locally.
use super::*;
use briefing::PreviewImageLoad;
use vesper_client_chat::chat::photos::Seen;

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
    pub credit: Value,
    #[serde(default)]
    pub seen: Seen,
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
pub(super) struct Served {
    pub items: Vec<ServedPhoto>,
}

pub(super) fn parse(payload: &Value) -> Option<Served> {
    if payload["v"] != 1 {
        return None;
    }
    let items = payload["items"].as_array()?;
    if items.len() > 6 {
        return None;
    }
    let items = items
        .iter()
        .filter_map(|item| {
            briefing::preview_path(item)?;
            let photo: ServedPhoto = serde_json::from_value(item.clone()).ok()?;
            (safe_link(&photo.page_url) && photo.width > 0 && photo.height > 0).then_some(photo)
        })
        .collect();
    Some(Served { items })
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
    subject::profile(
        row,
        photo.caption.clone(),
        &photo.credit,
        image,
        format!("served-profile-{}-{row}", photo.image_url),
        w,
        cx,
    )
}

/// Use the chosen dimensions throughout loading so a later preview cannot
/// move an earlier tile, swap its index or shift text below the strip.
pub(super) fn selected(
    served: &Served,
    w: &mut Window,
    cx: &mut App,
) -> Vec<media_cards::gallery::Photo> {
    served
        .items
        .iter()
        .filter(|p| !p.profile)
        .map(|p| media_cards::gallery::Photo {
            key: p.image_url.clone(),
            picture: picture(&p.image_url, w, cx),
            reserved: Some((p.width, p.height)),
            fit: None,
            item: cards::RbGalleryItem {
                url: Some(p.page_url.clone()),
                image: None,
                caption: Some(p.caption.clone()).filter(|c| !c.trim().is_empty()),
                source: Some(p.source.clone()),
            },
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

    let key = reply.message.clone().unwrap_or_default();
    Some(w.with_id(format!("served-photos-{key}-{row}"), |w| {
        media_cards::served_gallery(reply, images, None, w, cx).into_any_element()
    }))
}
