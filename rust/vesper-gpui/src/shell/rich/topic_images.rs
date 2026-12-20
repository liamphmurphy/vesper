//! Adaptive multi-image topic strip rendered above web-sourced assistant
//! replies. Reuses the authenticated `/api/v1/chat-messages/{id}/link-previews`
//! cache so no third-party hosts are contacted directly from the client.

use super::*;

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
    let epoch = ws.account.epoch;
    let previews = reply.previews(w, cx);
    let images = select(reply, markdown, None, &previews, w, cx);
    if images.is_empty() {
        return None;
    }
    Some(
        w.with_id(format!("topic-images-{epoch}-{msg_id}-{row_id}"), |w| {
            media_cards::topic_gallery(reply, previews, images, None, w, cx).into_any_element()
        }),
    )
}

pub(super) struct Selected {
    pub candidate: TopicImageCandidate,
    pub image: Arc<Image>,
    pub item: Option<cards::RbGalleryItem>,
}

/// Authored galleries compete with the cited pages in the same reply. Only
/// loaded images enter the ranking, so a missing publisher can't block a peer.
pub(super) fn select(
    reply: &Reply,
    markdown: &str,
    album: Option<&cards::RbGallerySpec>,
    previews: &Value,
    w: &mut Window,
    cx: &mut App,
) -> Vec<Selected> {
    let Some(owner) = reply.owner.upgrade() else {
        return vec![];
    };
    let ws = owner.read(cx);
    if reply.current(ws).is_none() {
        return vec![];
    };
    let Some(client) = ws.client.clone() else {
        return vec![];
    };
    let cache = ws.media.previews.clone();
    let epoch = ws.account.epoch;
    let inline = vesper_app_core::markdown_photos(markdown).collect::<Vec<_>>();
    let mut ranked = vec![];
    let mut other = vec![];
    for row in previews["previews"].as_array().into_iter().flatten() {
        let Some(url) = row["url"].as_str().filter(|u| safe_link(u)) else {
            continue;
        };
        let Some(path) = briefing::preview_path(row) else {
            continue;
        };
        let briefing::PreviewImageLoad::Ready(image, dims) =
            cache.image(&client, epoch, &path, w, cx)
        else {
            continue;
        };
        let item = album
            .and_then(|a| {
                a.items
                    .iter()
                    .find(|i| i.image.as_deref() == Some(url) || i.url.as_deref() == Some(url))
            })
            .cloned();
        let caption = item
            .as_ref()
            .and_then(|i| i.caption.as_deref())
            .or_else(|| inline.iter().find_map(|(u, c)| (*u == url).then_some(*c)));
        let mut candidate = TopicImageCandidate {
            source_url: url.into(),
            image_path: path,
            title: row["title"].as_str().unwrap_or_default().to_owned(),
            site: row["site"].as_str().unwrap_or_default().to_owned(),
            width: dims.map(|d| d.0),
            height: dims.map(|d| d.1),
        };
        let Some(context) = &reply.photos else {
            other.push(Selected {
                candidate,
                image,
                item,
            });
            continue;
        };
        let mut description = row["description"].as_str().unwrap_or_default().to_owned();
        if let (Some(a), Some(g_item)) = (album, &item) {
            if let Some(title) = &a.title {
                description.push(' ');
                description.push_str(title);
            }
            if let Some(subtitle) = &a.subtitle {
                description.push(' ');
                description.push_str(subtitle);
            }
            if let Some(publisher_url) = &g_item.url
                && let Some(path) = publisher_url
                    .split(['?', '#'])
                    .next()
                    .and_then(|s| s.split_once("://"))
                    .and_then(|(_, rest)| rest.split_once('/'))
                    .map(|(_, path)| path)
            {
                description.push(' ');
                description.push_str(path);
            }
        }
        let score = if album.is_some() {
            context
                .plan
                .score_for_gallery(&candidate, caption, &description)
        } else {
            context.plan.score(&candidate, caption, &description)
        };
        let Some(score) = score else {
            continue;
        };
        if let Some(label) = caption {
            candidate.title = label.into();
        }
        let direct = item
            .as_ref()
            .is_some_and(|i| i.image.as_deref() == Some(url));
        ranked.push((
            (score.0, score.1, direct, score.2),
            Selected {
                candidate,
                image,
                item,
            },
        ));
    }
    // Keep the original adaptive ordering for Spaces and legacy transcripts.
    let Some(context) = &reply.photos else {
        let candidates = other
            .iter()
            .map(|p| p.candidate.clone())
            .collect::<Vec<_>>();
        let mut seen = std::collections::HashSet::new();
        return select_topic_images_for_reply(markdown, &candidates)
            .into_iter()
            .filter_map(|candidate| {
                let i = other
                    .iter()
                    .position(|p| p.candidate.image_path == candidate.image_path)?;
                let pick = other.swap_remove(i);
                seen.insert(pick.image.id()).then_some(pick)
            })
            .collect();
    };
    let Some(doc) = reply.current(owner.read(cx)) else {
        return vec![];
    };
    ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    let mut seen = vec![];
    let mut images = vec![];
    let limit = if album.is_some() {
        context.plan.gallery_limit()
    } else {
        context.plan.limit
    };
    for (_, image) in ranked {
        let mark = cache.mark(&image.candidate.source_url, &image.image, cx);
        if seen.iter().any(|s| mark.matches(s)) || context.shown(doc, &mark) {
            continue;
        }
        if let Some(item) = &image.item
            && images
                .iter()
                .any(|p: &Selected| p.item.as_ref() == Some(item))
        {
            continue;
        }
        images.push(image);
        seen.push(mark);
        if images.len() >= limit {
            break;
        }
    }
    // Select by relevance, then keep the author's order for numbered
    // explanations and timelines. Extra cited alternatives come last.
    if let Some(album) = album {
        images.sort_by_key(|p| {
            album
                .items
                .iter()
                .position(|item| Some(item) == p.item.as_ref())
                .unwrap_or(usize::MAX)
        });
    } else if !inline.is_empty() {
        images.sort_by_key(|p| {
            inline
                .iter()
                .position(|(url, _)| *url == p.candidate.source_url)
                .unwrap_or(usize::MAX)
        });
    }
    if !seen.is_empty() {
        context.remember(doc, seen);
    }
    images
}
