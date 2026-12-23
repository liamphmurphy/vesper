//! Photos the control plane stored for an older settled reply
//! (`chat_messages.photos`). New replies carry no payload: pictures appear
//! only where the model authored them. A stored payload is shown exactly as
//! saved so existing chats keep what they showed; the client never selects
//! or searches for pictures of its own.
use super::*;
use briefing::PreviewImageLoad;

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
    parse(doc.meta.get(row)?.get("photos")?)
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
) -> Option<Profile> {
    let photo = served.items.iter().find(|p| p.profile)?;
    let image = picture(&photo.image_url, w, cx);
    portrait(
        row,
        photo.caption.clone(),
        &photo.credit,
        image,
        format!("served-profile-{}-{row}", photo.image_url),
        w,
        cx,
    )
}

pub(super) struct Profile {
    pub photo: Div,
    pub credit: Div,
    pub wide: bool,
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

/// The stored portrait with its source and licence controls, loading
/// placeholder and fullscreen viewer.
fn portrait(
    row: usize,
    title: String,
    credit: &Value,
    image: PreviewImageLoad,
    key: String,
    w: &mut Window,
    cx: &mut App,
) -> Option<Profile> {
    let dimensions = match &image {
        PreviewImageLoad::Ready(_, dims) => *dims,
        PreviewImageLoad::Loading => {
            let pair = &credit["dimensions"];
            Some((
                u32::try_from(pair[0].as_u64()?).ok()?,
                u32::try_from(pair[1].as_u64()?).ok()?,
            ))
        }
        PreviewImageLoad::Failed => return None,
    };
    let wide = dimensions.is_some_and(|(x, y)| x > y);
    let author = credit["author"].as_str()?;
    let license = credit["license"].as_str()?;
    let source = credit["source"]
        .as_str()?
        .strip_prefix("https://commons.wikimedia.org/wiki/File:")?;
    let source = format!("https://commons.wikimedia.org/wiki/File:{source}");
    let terms = credit["license_url"]
        .as_str()?
        .strip_prefix("https://creativecommons.org/")?;
    let terms = format!("https://creativecommons.org/{terms}");
    let link = |id: &'static str, label: String, url: String| {
        Button::new((id, row))
            .ghost()
            .small()
            .px_1()
            .max_w_full()
            .text_size(px(12.))
            .text_color(rgb(MUTED))
            .tooltip(url.clone())
            .label(label)
            .on_click(move |_, _, cx| cx.open_url(&url))
    };
    let credit_line = div()
        .flex()
        .flex_wrap()
        .items_center()
        .min_w_0()
        .child(link(
            "commons-source",
            format!("Photo · {author}"),
            source.clone(),
        ))
        .child(link("commons-license", license.to_string(), terms));
    let item = cards::RbGalleryItem {
        url: Some(source),
        caption: Some(title),
        source: Some(format!("{author} · Wikimedia Commons · {license}")),
        image: None,
    };
    let photo = w.with_id(key, |w| {
        if matches!(image, PreviewImageLoad::Loading) {
            let (x, y) = dimensions.unwrap_or((1, 1));
            let ratio = (x as f32 / y.max(1) as f32).clamp(0.6, 2.6);
            return div()
                .w_full()
                .max_w(px(400. * ratio))
                .aspect_ratio(ratio)
                .min_h(px(96.))
                .max_h(px(400.))
                .rounded(px(16.))
                .bg(rgb(hig::RAISED));
        }
        let reply = w
            .root::<gpui_component::Root>()
            .flatten()
            .and_then(|root| root.read(cx).view().clone().downcast::<Workspace>().ok())
            .and_then(|view| {
                let ws = view.read(cx);
                let page = ws.visible_chat();
                Reply::new(view.downgrade(), page, ws.pages.get(page)?, row)
            });
        media_cards::profile_photo(reply.as_ref(), item, image, w, cx)
    });
    Some(Profile {
        photo,
        credit: credit_line,
        wide,
    })
}
