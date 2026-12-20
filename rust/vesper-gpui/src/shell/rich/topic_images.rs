//! Adaptive multi-image topic strip rendered above web-sourced assistant
//! replies. Reuses the authenticated `/api/v1/chat-messages/{id}/link-previews`
//! cache so no third-party hosts are contacted directly from the client.

use super::*;
use std::collections::HashMap;
use vesper_client_chat::chat::topic_images::{
    TopicImageCandidate, select_topic_images_for_reply, should_show_topic_images,
};

/// Checks whether an assistant reply should look up cached topic
/// images (it cites web URLs and does not already render an explicit visual
/// fence).
pub(super) fn eligible(markdown: &str) -> bool {
    (markdown.contains("https://") || markdown.contains("http://"))
        && should_show_topic_images(markdown)
}

/// Renders the adaptive topic-image strip (or its fullscreen viewer when open)
/// for an assistant reply. Collapses to `None` when nothing qualifies.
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
        .clone()
        .or_else(|| reply.live.as_ref().map(|(turn, _)| turn.clone()))?;
    let client = ws.client.clone()?;
    let epoch = ws.account.epoch;
    let cache = ws.media.previews.clone();
    let previews = reply.previews(w, cx);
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
        let (image, dims) = match cache.image(&client, epoch, &path, w, cx) {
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

    let mut seen = std::collections::HashSet::new();
    let images: Vec<_> = select_topic_images_for_reply(markdown, &raw_candidates)
        .into_iter()
        .filter_map(|candidate| {
            let image = images_by_path.remove(&candidate.image_path)?;
            // GPUI computes the image id from its bytes, including when two
            // publishers serve the same syndicated photo under different URLs.
            seen.insert(image.id()).then_some((candidate, image))
        })
        .collect();
    if images.is_empty() {
        return None;
    }
    Some(
        w.with_id(format!("topic-images-{epoch}-{msg_id}-{row_id}"), |w| {
            media_cards::topic_gallery(reply, previews, images, w, cx).into_any_element()
        }),
    )
}
