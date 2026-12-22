//! Presentation primitives a persona arranges freely. Every attribute maps
//! to a bounded step or a palette role, so no value can break either
//! appearance or the card's width.
use super::*;
use special::pill;

/// Semantic tone to a palette role. Unknown tones read as neutral.
pub(super) fn tone(name: &str) -> Option<u32> {
    Some(match name {
        "accent" => hig::VIOLET,
        "info" => hig::BLUE,
        "success" => hig::GREEN,
        "warning" => hig::ORANGE,
        "danger" => hig::RED,
        _ => return None,
    })
}

/// Spacing steps 0-6 on the 4 pt grid; anything else falls back.
fn step(raw: &str, fallback: f32) -> f32 {
    raw.parse::<u8>()
        .map_or(fallback, |v| f32::from(v.min(6)) * 4.)
}

impl View<'_> {
    pub(super) fn presentation(
        &self,
        n: &Part,
        width: f32,
        w: &mut Window,
        cx: &mut App,
    ) -> Option<Div> {
        let accent = tone(n.get("tone"));
        Some(match n.tag.as_str() {
            "Box" => {
                let pad = step(n.get("pad"), 0.);
                let inner = (width - 2. * pad).max(1.);
                let mut base = div().flex().min_w_0().gap(px(step(n.get("gap"), 8.)));
                base = if n.get("direction") == "row" {
                    base.flex_row().flex_wrap()
                } else {
                    base.flex_col()
                };
                base = match n.get("align") {
                    "center" => base.items_center(),
                    "end" => base.items_end(),
                    "start" => base.items_start(),
                    _ => base,
                };
                base = match n.get("justify") {
                    "center" => base.justify_center(),
                    "end" => base.justify_end(),
                    "between" => base.justify_between(),
                    _ => base,
                };
                base = surface(base.p(px(pad)), n.get("surface"), accent);
                if n.get("direction") != "row" {
                    return Some(self.children(base, n, inner, w, cx));
                }
                // Children share the row and wrap below ~140 pt each; a
                // full-width child would force every sibling onto its own line.
                let visible: Vec<_> = n.children.iter().filter(|c| self.visible(c)).collect();
                let gap = step(n.get("gap"), 8.);
                let cols = visible.len().max(1) as f32;
                let size = ((inner - gap * (cols - 1.)) / cols).max(140.);
                for child in visible {
                    base = base.child(
                        div()
                            .flex_1()
                            .min_w(px(140.))
                            .child(self.node(child, size, w, cx)),
                    );
                }
                base
            }
            "Card" => {
                let kind = match n.get("surface") {
                    "" => "raised",
                    kind => kind,
                };
                let mut base = surface(stack().p_3(), kind, accent);
                if !n.get("title").is_empty() {
                    base = base.child(strong(n.get("title").to_owned()).text_size(px(15.)));
                }
                self.children(base, n, width - 26., w, cx)
            }
            "Section" => {
                let mut base = stack().gap_2();
                if !n.get("title").is_empty() {
                    base = base.child(strong(n.get("title").to_owned()).text_size(px(17.)));
                }
                if !n.get("subtitle").is_empty() {
                    base = base.child(muted(n.get("subtitle").to_owned()));
                }
                self.children(base, n, width, w, cx)
            }
            "Text" => {
                let size = match n.get("size") {
                    "title" => 22.,
                    "headline" => 17.,
                    "small" => 12.,
                    "caption" => 11.,
                    _ => 14.,
                };
                let weight = match n.get("weight") {
                    "bold" => FontWeight::BOLD,
                    "medium" => FontWeight::MEDIUM,
                    _ if size >= 17. => FontWeight::SEMIBOLD,
                    _ => FontWeight::NORMAL,
                };
                let mut base = stack().gap_1().text_size(px(size)).font_weight(weight);
                base = match n.get("align") {
                    "center" => base.text_center().items_center(),
                    "end" => base.text_right().items_end(),
                    _ => base,
                };
                if let Some(color) = accent {
                    base = base.text_color(rgb(color));
                } else if n.get("tone") == "neutral" {
                    base = base.text_color(rgb(MUTED));
                }
                self.children(base, n, width, w, cx)
            }
            "Quote" => {
                let mut base = stack()
                    .gap_1()
                    .pl_3()
                    .border_l_2()
                    .border_color(rgb(accent.unwrap_or(hig::VIOLET)))
                    .italic();
                base = self.children(base, n, width - 14., w, cx);
                if !n.get("cite").is_empty() {
                    base = base.child(muted(format!("— {}", n.get("cite"))));
                }
                base
            }
            "Badge" => {
                let (label, id) = (n.get("label").to_owned(), n.id);
                row()
                    .child(pill(label, accent.unwrap_or(MUTED)))
                    .debug_selector(move || format!("ui-badge-{id}"))
            }
            "Divider" => div().w_full().h(px(1.)).my_1().bg(rgb(hig::LINE)),
            _ => return None,
        })
    }
}

fn surface(base: Div, kind: &str, accent: Option<u32>) -> Div {
    let line = accent.unwrap_or(BORDER);
    match kind {
        "plain" => base,
        "sunken" => base.rounded_lg().bg(rgb(hig::LINE).opacity(0.35)),
        "outline" => base.rounded_lg().border_1().border_color(rgb(line)),
        // Raised is the default for a Card; a Box asks for it explicitly.
        "raised" | "" if accent.is_some() || kind == "raised" => base
            .rounded_lg()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(line)),
        _ => base,
    }
}
