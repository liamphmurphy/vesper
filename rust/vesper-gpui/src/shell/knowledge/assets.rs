use super::*;

use gpui_component::Icon;
use gpui_kit_assets::IconName as Glyph;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};
use vesper_client_knowledge::{
    core::api_helpers::{EmbedClassifyInput, classify_embed},
    editor::syntax::parse_wiki_target,
};

pub(super) mod download;
#[cfg(test)]
mod tests;
mod upload;
mod view;

const ASSET_PATH: &str = "/api/v1/knowledge/assets/";

// Only accept a single path component from a server-resolved asset route.
// Never pass an embed URL, Markdown destination or Library URL to the client.
fn asset_id(path: &str) -> Option<&str> {
    path.strip_prefix(ASSET_PATH).filter(|id| valid(id))
}

struct Card {
    reference: String,
    title: String,
    detail: String,
    asset: Option<String>,
    page: Option<String>,
    image: bool,
}

impl Card {
    fn resolved(embed: EmbedClassifyInput) -> Self {
        let target = parse_wiki_target(&embed.ref_val).filter(|t| t.is_embed);
        let title = embed
            .title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| target.as_ref().map(|t| t.display_label(None)))
            .unwrap_or_else(|| embed.ref_val.clone());
        let class = classify_embed(&embed);
        let asset = embed
            .url
            .as_deref()
            .and_then(asset_id)
            .filter(|_| embed.available && matches!(embed.kind.as_str(), "file" | "image"))
            .map(str::to_owned);
        let page = target
            .filter(|_| embed.available && embed.kind == "page")
            .map(|t| t.ref_str);
        let kind = if !embed.available {
            "Unavailable"
        } else if embed.kind == "page" {
            "Page"
        } else if embed.kind == "design" {
            "Design"
        } else if class.is_pdf {
            "PDF"
        } else if class.is_video {
            "Video"
        } else if class.is_audio {
            "Audio"
        } else if class.is_image {
            "Image"
        } else if class.is_file {
            "File"
        } else {
            "Embed"
        };
        // Render excerpts as literal text, including any nested embeds or HTML.
        let excerpt = embed
            .markdown
            .as_deref()
            .filter(|_| embed.available)
            .unwrap_or_default()
            .trim()
            .chars()
            .take(180)
            .collect::<String>();
        let detail = if excerpt.is_empty() {
            kind.to_owned()
        } else {
            format!(
                "{kind} · {}",
                excerpt.split_whitespace().collect::<Vec<_>>().join(" ")
            )
        };
        Self {
            reference: embed.ref_val,
            title,
            detail,
            asset,
            page,
            image: class.is_image,
        }
    }
}

fn cards(page: &Value) -> Vec<Card> {
    let mut seen = HashSet::new();
    page["embeds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let raw = item["ref"].as_str()?;
            if raw.is_empty() || !seen.insert(raw) {
                return None;
            }
            serde::Deserialize::deserialize(item).ok()
        })
        .map(Card::resolved)
        .collect()
}

enum Picture {
    Loading,
    Ready(Arc<Image>),
    Failed(&'static str),
}

#[derive(Default)]
pub(in crate::shell) struct Assets {
    generation: u64,
    cards: Vec<Card>,
    index: usize,
    inserted: Option<String>,
    collapsed: bool,
    picture: Option<(String, Picture)>,
    uploading: Option<String>,
    pending: Vec<String>,
    error: Option<String>,
    downloading: Option<String>,
    saved: HashMap<String, PathBuf>,
}

impl Assets {
    pub(in crate::shell) fn new(_w: &mut Window, _cx: &mut Context<Workspace>) -> Self {
        Self::default()
    }

    fn selected(&self) -> Option<&Card> {
        self.cards.get(self.index)
    }

    fn refresh(&mut self, generation: u64, page: &Value) {
        if self.generation != generation {
            *self = Self {
                generation,
                collapsed: true,
                ..Self::default()
            };
        }
        let next = cards(page);
        // A save for earlier edits can arrive while an upload is being
        // inserted. Wait for the save containing the actual new reference.
        if let Some(index) = self
            .inserted
            .as_ref()
            .and_then(|raw| next.iter().position(|card| card.reference == *raw))
        {
            self.index = index;
            self.inserted = None;
        } else {
            self.index = self
                .selected()
                .and_then(|old| next.iter().position(|c| c.reference == old.reference))
                .unwrap_or(0);
        }
        self.saved
            .retain(|id, _| next.iter().any(|c| c.asset.as_ref() == Some(id)));
        self.cards = next;
    }
}

impl Workspace {
    pub(in crate::shell) fn refresh_assets(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let k = &mut self.knowledge;
        k.assets.refresh(k.generation, &k.page);
        self.preview_note_asset(w, cx);
        cx.notify();
    }

    // Only the visible card needs decoded pixels. Keep one bounded, static
    // raster, using the same size and format checks as the chat inspector.
    fn preview_note_asset(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let k = &mut self.knowledge;
        let a = &mut k.assets;
        let Some(id) = a
            .selected()
            .filter(|c| c.image)
            .and_then(|c| c.asset.clone())
        else {
            a.picture = None;
            return;
        };
        if a.collapsed || a.picture.as_ref().is_some_and(|(cached, _)| cached == &id) {
            return;
        }
        let Some(client) = &self.client else { return };
        let editor = k.editor.entity_id();
        let rx = client.preview(format!("{ASSET_PATH}{id}"));
        a.picture = Some((id.clone(), Picture::Loading));
        cx.spawn_in(w, async move |this, cx| {
            use crate::live::media::Preview;
            let result = rx.recv().await.unwrap_or(Err("Session ended"));
            let _ = this.update_in(cx, |ws, _, cx| {
                let k = &mut ws.knowledge;
                if k.editor.entity_id() != editor || k.generation != k.assets.generation {
                    return;
                }
                let Some((key, picture)) = &mut k.assets.picture else {
                    return;
                };
                if *key != id {
                    return;
                }
                *picture = match result {
                    Ok(Preview::Png(bytes)) => {
                        Picture::Ready(Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
                    }
                    Ok(Preview::Text(_)) => Picture::Failed("No image preview"),
                    Err(message) => Picture::Failed(message),
                };
                cx.notify();
            });
        })
        .detach();
    }
}
