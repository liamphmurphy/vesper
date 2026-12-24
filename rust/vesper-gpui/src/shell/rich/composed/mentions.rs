//! Name previews. A `Mention` names something the block's own text says in
//! passing; the first place the text says it becomes a link whose hover card
//! shows the mention. Only the reply's text is matched, never the person's.
use super::*;
use gpui_kit_assets::IconName as Glyph;
use media_cards::frames::{self, Kind};
use media_cards::{Pic, picture_states};
use std::collections::BTreeMap;

const SCHEME: &str = "mention:";

/// Where `name` first appears in `text` as a whole word, outside code and
/// outside an existing link's label.
fn find(text: &str, name: &str) -> Option<usize> {
    text.match_indices(name).map(|(at, _)| at).find(|&at| {
        let before = &text[..at];
        let after = &text[at + name.len()..];
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        let open = before.matches('[').count() > before.matches(']').count();
        let code = before.matches('`').count() % 2 == 1;
        !word(before.chars().next_back()) && !word(after.chars().next()) && !open && !code
    })
}

/// The block's prose with each Mention's first occurrence linked, keyed by
/// the prose node it changed. Mentions claim occurrences in document order.
pub(super) fn link_prose(doc: &Document) -> BTreeMap<usize, String> {
    let mut mentions = Vec::new();
    let mut prose = Vec::new();
    doc.root.walk(&mut |n| match n.tag.as_str() {
        "Mention" if n.get("name").trim().chars().count() >= 2 => {
            mentions.push((n.id, n.get("name").trim().to_owned()))
        }
        "#" if !n.text.is_empty() => prose.push((n.id, n.text.clone())),
        _ => {}
    });
    let mut changed = BTreeMap::new();
    for (id, name) in mentions {
        // The name can't itself contain Markdown link syntax.
        if name.contains(['[', ']', '(', ')', '`']) {
            continue;
        }
        for (prose_id, text) in &mut prose {
            if let Some(at) = find(text, &name) {
                text.replace_range(at..at + name.len(), &format!("[{name}]({SCHEME}{id})"));
                changed.insert(*prose_id, text.clone());
                break;
            }
        }
    }
    changed
}

#[derive(Clone)]
struct Card {
    title: String,
    subtitle: String,
    text: String,
    kind: Kind,
    pics: Vec<Pic>,
    url: Option<String>,
}

/// The hover cards of one block, shared by its prose views.
pub(in crate::shell::rich) struct Mentions {
    cards: BTreeMap<usize, Card>,
    reply: Option<Reply>,
}

impl Mentions {
    pub(super) fn new(view: &View, root: &Part) -> Option<Arc<Self>> {
        let mut cards = BTreeMap::new();
        root.walk(&mut |n| {
            if n.tag != "Mention" {
                return;
            }
            let text = n
                .children
                .iter()
                .filter(|c| c.tag == "#")
                .map(|c| c.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let url = n.get("url");
            cards.insert(
                n.id,
                Card {
                    title: n.get("name").trim().to_owned(),
                    subtitle: n.get("subtitle").to_owned(),
                    text,
                    kind: View::template_kind(n),
                    pics: n
                        .children
                        .iter()
                        .filter(|c| c.tag == "Image")
                        .map(|c| view.pic(c))
                        .collect(),
                    url: (url.starts_with("https://") && safe_link(url)).then(|| url.to_owned()),
                },
            );
        });
        (!cards.is_empty()).then(|| {
            Arc::new(Self {
                cards,
                reply: view.reply.cloned(),
            })
        })
    }

    fn card(&self, url: &str) -> Option<&Card> {
        self.cards.get(&url.strip_prefix(SCHEME)?.parse().ok()?)
    }

    pub(in crate::shell::rich) fn knows(&self, url: &str) -> bool {
        self.card(url).is_some()
    }

    pub(in crate::shell::rich) fn tooltip(&self, url: &str, cx: &mut App) -> Option<AnyView> {
        let card = self.card(url)?.clone();
        let reply = self.reply.clone();
        Some(cx.new(|_| Preview { card, reply }).into())
    }

    /// Opens the mention's page. True when `url` was a mention at all.
    pub(in crate::shell::rich) fn open(&self, url: &str, cx: &mut App) -> bool {
        let Some(card) = self.card(url) else {
            return url.starts_with(SCHEME);
        };
        let page = card.url.clone().or_else(|| {
            card.pics
                .iter()
                .flat_map(|p| [Some(p.source.clone()), p.url.clone()])
                .flatten()
                .find(|u| safe_link(u))
        });
        if let Some(page) = page {
            cx.open_url(&page);
        }
        true
    }
}

struct Preview {
    card: Card,
    reply: Option<Reply>,
}

impl Render for Preview {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let card = &self.card;
        let pics: Vec<&Pic> = card.pics.iter().collect();
        let states = picture_states(self.reply.as_ref(), &pics, w, cx);
        let size = if card.kind.ratio() >= 1. {
            (72. * card.kind.ratio().min(1.6), 72.)
        } else {
            (72., 72. / card.kind.ratio())
        };
        let thumb = (!states.is_empty()).then(|| {
            let state = &states[frames::first_usable(&states)];
            div()
                .flex_none()
                .w(px(size.0))
                .h(px(size.1))
                .child(frames::frame(state, card.kind, [8.; 4], 0, w, cx))
        });
        div()
            .w(px(336.))
            .p(px(14.))
            .flex()
            .gap(px(16.))
            .items_start()
            .rounded(px(12.))
            .bg(rgb(hig::RAISED))
            .border_1()
            .border_color(rgb(BORDER))
            .shadow_lg()
            .debug_selector(|| "mention-card".into())
            .children(thumb)
            .child(
                stack()
                    .gap(px(3.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .gap_2()
                            .child(
                                strong(card.title.clone())
                                    .text_size(px(15.5))
                                    .min_w_0()
                                    .truncate(),
                            )
                            .when(card.url.is_some(), |d| {
                                d.child(hig::icon(Glyph::ArrowUpRight, hig::SOFT, 14.))
                            }),
                    )
                    .when(!card.subtitle.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(13.))
                                .text_color(rgb(MUTED))
                                .truncate()
                                .child(card.subtitle.clone()),
                        )
                    })
                    .when(!card.text.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(13.))
                                .line_clamp(3)
                                .child(card.text.clone()),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_whole_word_in_the_replys_own_text_becomes_the_preview() {
        let doc = ui::parse(
            "<Mention name=\"Future Nostalgia\" subtitle=\"2020\"/>\nShe made `Future Nostalgia` and [Future Nostalgia Tour](https://a.example) before Future Nostalgias and then Future Nostalgia, her second album.\n<Mention name=\"Houdini\"/>\nNo match here.",
            false,
        )
        .unwrap();
        let linked = link_prose(&doc);
        let text = linked.values().next().unwrap();
        assert!(
            text.ends_with("then [Future Nostalgia](mention:1), her second album."),
            "{text}"
        );
        assert_eq!(
            text.matches("mention:").count(),
            1,
            "only the first is linked"
        );
        assert_eq!(linked.len(), 1, "a name the text never says links nothing");
    }
}
