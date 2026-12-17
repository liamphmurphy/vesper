//! Native planning cards. The outer panel and fence actions belong to the caller.
use super::*;
use crate::shell::rich::frame::ink as rgb;
use serde_json::json;
use vesper_transport::Method;

mod compare;
mod decision;
mod week;
pub(super) use compare::compare;
pub(super) use decision::decision;
pub(super) use week::week;

fn row() -> Div {
    div().flex().items_center().min_w_0().gap(px(9.))
}

fn stack() -> Div {
    div().flex().flex_col().min_w_0().gap(px(9.))
}

fn strong(text: impl Into<SharedString>) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(text.into())
}

fn header(title: String, subtitle: Option<String>) -> Div {
    row().gap(px(11.)).flex_wrap().child(
        stack()
            .gap(px(4.))
            .flex_1()
            .min_w(px(158.))
            .child(strong(title).text_size(px(19.)).line_height(px(24.)))
            .children(subtitle.map(muted)),
    )
}

fn footer() -> Div {
    row()
        .flex_wrap()
        .gap(px(10.))
        .border_t_1()
        .border_color(rgb(BORDER))
        .pt(px(12.))
}

fn well() -> Div {
    stack()
        .p(px(12.))
        .rounded(px(11.))
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(hig::RAISED).opacity(0.55))
}

fn pill(label: impl Into<SharedString>, tone: u32) -> Div {
    strong(label)
        .text_size(px(11.))
        .line_height(px(15.))
        .text_color(rgb(tone))
        .bg(rgb(hig::RAISED))
        .rounded(px(6.))
        .px(px(7.))
        .py(px(3.))
}

fn control(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id)
        .small()
        .h(px(31.))
        .px(px(11.))
        .rounded(px(8.))
        .label(label)
}

fn segment(
    id: &'static str,
    labels: [&'static str; 2],
    selected: bool,
    state: &Entity<controls::State>,
) -> Div {
    row()
        .flex_wrap()
        .gap(px(2.))
        .p(px(3.))
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(hig::SUNKEN))
        .children(labels.into_iter().enumerate().map(|(i, label)| {
            let value = i == 1;
            let state = state.clone();
            control((id, i), label)
                .toggled(value == selected)
                .when(value != selected, |b| b.ghost())
                .h(px(28.))
                .px(px(10.))
                .rounded(px(6.))
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    state.update(cx, |s, cx| {
                        s.expanded = Some(value);
                        cx.notify();
                    });
                    w.refresh();
                })
        }))
}

fn ring(fraction: f64, label: String, tone: u32) -> Div {
    let arc = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let center = bounds.origin + point(bounds.size.width / 2., bounds.size.height / 2.);
            for (fraction, color) in [(1., BORDER), (fraction, tone)] {
                if fraction <= 0. {
                    continue;
                }
                let steps = (fraction * 90.).ceil().max(1.) as usize;
                let p = |i: usize| {
                    let angle = i as f64 / steps as f64 * fraction * std::f64::consts::TAU;
                    center + point(px(34. * angle.sin() as f32), px(-34. * angle.cos() as f32))
                };
                let mut path = PathBuilder::stroke(px(6.));
                path.move_to(p(0));
                for i in 1..=steps {
                    path.line_to(p(i));
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgb(color));
                }
            }
        },
    );
    div()
        .relative()
        .size(px(74.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(arc.absolute().inset_0())
        .child(strong(label).text_size(px(15.)).text_color(rgb(tone)))
}

fn remaining(item: &planning::RbGaugeItem) -> f64 {
    if item.met() {
        0.
    } else if item.lower_is_better {
        item.value - item.target
    } else {
        item.target - item.value
    }
}

pub(super) fn gauge(
    base: Div,
    v: &planning::RbGauge,
    state: &Entity<controls::State>,
    s: &controls::State,
) -> Div {
    let left = s.expanded.unwrap_or(false);
    let met = v.items.iter().filter(|item| item.met()).count();
    base.child(
        header(
            v.title.clone().unwrap_or_else(|| "Gauge".into()),
            Some(format!("{met} of {} targets met", v.items.len())),
        )
        .child(segment("gauge-mode", ["Progress", "Left"], left, state)),
    )
    .children(v.items.chunks(3).map(|items| {
        row()
            .gap(px(10.))
            .items_stretch()
            .flex_wrap()
            .children(items.iter().enumerate().map(|(i, item)| {
                let fraction = item.fraction();
                let (label, detail) = if left {
                    let amount = item.formatted(remaining(item));
                    (amount.clone(), format!("{amount} left"))
                } else {
                    let (value, target) = (item.formatted(item.value), item.formatted(item.target));
                    (
                        format!("{:.0}%", fraction * 100.),
                        if item.lower_is_better {
                            item.progress_text()
                        } else {
                            format!("{value} of {target}")
                        },
                    )
                };
                // Put wide formatted amounts in the caption where they can wrap.
                let label = if label.chars().count() > 7 {
                    String::new()
                } else {
                    label
                };
                well()
                    .flex_1()
                    .min_w(px(96.))
                    .items_center()
                    .text_center()
                    .child(ring(
                        fraction,
                        label,
                        [hig::BLUE, hig::GREEN, hig::ORANGE][i],
                    ))
                    .child(strong(item.label.clone()))
                    .child(muted(detail))
                    .children(item.note.clone().map(muted))
            }))
    }))
}

fn color_pair(v: &planning::RbPalette, selection: Option<usize>) -> (usize, usize) {
    let fallback = (usize::from(v.colors.len() > 1), 0);
    let pair = v
        .pairs
        .first()
        .map_or(fallback, |p| (p.foreground as usize, p.background as usize));
    if let Some(index) = selection.filter(|&i| i < v.colors.len()) {
        (
            index,
            v.pairs
                .iter()
                .find(|p| p.foreground as usize == index && p.background as usize == pair.1)
                .or_else(|| v.pairs.iter().find(|p| p.foreground as usize == index))
                .map_or(pair.1, |p| p.background as usize),
        )
    } else {
        pair
    }
}

fn swatch(color: &planning::RbPaletteRgb) -> Rgba {
    gpui::rgb(u32::from_str_radix(&color.hex()[1..], 16).unwrap_or(0))
}

pub(super) fn palette(
    base: Div,
    v: &planning::RbPalette,
    state: &Entity<controls::State>,
    s: &controls::State,
) -> Div {
    let dark = !s.expanded.unwrap_or(false);
    let (fg, bg) = color_pair(v, s.cursor);
    let foreground = &v.colors[fg];
    let background = &v.colors[bg];
    let ink = foreground.rgb_in(dark);
    let surface = background.rgb_in(dark);
    let ratio = ink.contrast(&surface);
    use planning::RbContrastLevel::*;
    let (rating, tone) = match planning::rb_contrast_level(ratio) {
        Aaa => ("AAA", hig::GREEN),
        Aa => ("AA", hig::GREEN),
        AaLarge => ("Large text only", hig::ORANGE),
        Fail => ("Fails AA", hig::ORANGE),
    };
    let hex = ink.hex();
    base.child(
        header(
            v.title.clone().unwrap_or_else(|| "Palette".into()),
            Some(format!("Foreground on {}", background.name_or_hex())),
        )
        .when(v.has_dark_variants(), |h| {
            h.child(segment(
                "palette-appearance",
                ["Dark", "Light"],
                !dark,
                state,
            ))
        }),
    )
    .child(
        well()
            .gap(px(3.))
            .p(px(22.))
            .bg(swatch(&surface))
            .text_color(swatch(&ink))
            .child(
                div()
                    .font_family("Georgia")
                    .text_size(px(36.))
                    .line_height(px(43.))
                    .child("The tide is turning."),
            )
            .child("Small text should hold up, too."),
    )
    .child(
        row().flex_wrap().gap(px(9.)).children(
            v.colors
                .iter()
                .enumerate()
                .filter(|(i, _)| {
                    *i != bg
                        || v.colors.len() == 1
                        || v.pairs.iter().any(|p| p.foreground as usize == *i)
                })
                .map(|(i, color)| {
                    let state = state.clone();
                    Button::new(("palette-foreground", i))
                        .flex_1()
                        .min_w(px(68.))
                        .h_auto()
                        .rounded(px(8.))
                        .p(px(5.))
                        .when(i == fg, |b| {
                            b.border_color(rgb(hig::BLUE)).bg(rgb(hig::SELECTED))
                        })
                        .toggled(i == fg)
                        .accessibility_label(color.name_or_hex())
                        .tooltip(
                            color
                                .role
                                .clone()
                                .unwrap_or_else(|| color.rgb_in(dark).hex()),
                        )
                        .child(
                            stack()
                                .gap(px(6.))
                                .w_full()
                                .text_center()
                                .text_size(px(12.))
                                .child(
                                    div()
                                        .h(px(53.))
                                        .rounded(px(6.))
                                        .bg(swatch(&color.rgb_in(dark))),
                                )
                                .child(color.name_or_hex()),
                        )
                        .on_click(move |_, w, cx| {
                            cx.stop_propagation();
                            state.update(cx, |s, cx| {
                                s.cursor = Some(i);
                                cx.notify();
                            });
                            w.refresh();
                        })
                }),
        ),
    )
    .child(
        footer()
            .child(strong(format!("{ratio:.2}:1")).text_size(px(20.)))
            .child(pill(rating, tone))
            .child(div().flex_1())
            .child(copy("copy-foreground", "Copy foreground hex", hex.clone()).label(hex)),
    )
}

// Scope receipts to a rendered card and the current account. Only a live chat
// can submit writes from a card, and confirmation comes from the server.
#[derive(Default)]
struct Receipt {
    queued: Option<Task<()>>,
    pending: bool,
    id: Option<String>,
    error: Option<&'static str>,
}

#[derive(Clone)]
struct Writes {
    owner: WeakEntity<Workspace>,
    reply: Reply,
    epoch: u64,
}

impl Writes {
    fn new(reply: Option<&Reply>, window: &Window, cx: &App) -> Option<Self> {
        let root = window.root::<gpui_component::Root>()??;
        let owner = root.read(cx).view().clone().downcast::<Workspace>().ok()?;
        let ws = owner.read(cx);
        let reply = reply?;
        if reply.current(ws)?.archived {
            return None;
        }
        ws.client.as_ref()?;
        Some(Self {
            owner: owner.downgrade(),
            reply: reply.clone(),
            epoch: ws.account.epoch,
        })
    }

    fn receipt(
        &self,
        key: impl std::fmt::Display,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Receipt> {
        // The account is part of the key so a late response cannot transfer a
        // prior account's receipt to the current account.
        window.use_keyed_state(
            format!("planning-write-{}-{key}", self.epoch),
            cx,
            |_, _| Receipt::default(),
        )
    }

    fn bind(
        &self,
        button: Button,
        receipt: &Entity<Receipt>,
        method: Method,
        path: String,
        data: Option<Value>,
    ) -> Button {
        let target = self.clone();
        let receipt = receipt.clone();
        button.on_click(move |_, w, cx| {
            cx.stop_propagation();
            target.submit(&receipt, method.clone(), path.clone(), data.clone(), w, cx);
        })
    }

    fn submit(
        &self,
        receipt: &Entity<Receipt>,
        method: Method,
        path: String,
        data: Option<Value>,
        w: &mut Window,
        cx: &mut App,
    ) {
        let _ = self.owner.update(cx, |ws, cx| {
            if ws.account.epoch != self.epoch
                || self.reply.current(ws).is_none_or(|d| d.archived)
                || receipt.read(cx).pending
            {
                return;
            }
            let removing = method == Method::DELETE;
            if removing != receipt.read(cx).id.is_some() {
                return;
            }
            receipt.update(cx, |r, cx| {
                r.pending = true;
                r.error = None;
                cx.notify();
            });
            let receipt = receipt.clone();
            ws.request(method, path, data, w, cx, move |_, result, _, cx| {
                receipt.update(cx, |r, cx| {
                    r.pending = false;
                    match result {
                        Ok(_) if removing => r.id = None,
                        Ok(result) => {
                            r.id = result["id"]
                                .as_str()
                                .filter(|id| {
                                    !id.is_empty()
                                        && id
                                            .bytes()
                                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                                })
                                .map(str::to_owned);
                            if r.id.is_none() {
                                r.error = Some("Server response did not include a record ID.");
                            }
                        }
                        Err(error) => r.error = Some(error),
                    }
                    cx.notify();
                });
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gauge_remaining_respects_direction_and_overachievement() {
        let gauge = planning::parse_rb_gauge(
            r#"{"items":[{"label":"A","value":6,"target":4},{"label":"B","value":5,"target":4,"start":9},{"label":"C","value":3,"target":8}]}"#.into(),
        )
        .unwrap();
        assert_eq!(
            gauge.items.iter().map(remaining).collect::<Vec<_>>(),
            [0., 1., 5.]
        );
    }

    #[test]
    fn palette_uses_declared_backgrounds_and_contrast() {
        let palette = planning::parse_rb_palette(
            r##"{"colors":["#000","#888","#fff"],"pairs":[["#000","#fff"],["#888","#000"]]}"##
                .into(),
        )
        .unwrap();
        assert_eq!(color_pair(&palette, None), (0, 2));
        assert_eq!(color_pair(&palette, Some(1)), (1, 0));
        let (fg, bg) = color_pair(&palette, None);
        assert_eq!(
            palette.colors[fg]
                .rgb_in(false)
                .contrast(&palette.colors[bg].rgb_in(false)),
            21.
        );
    }
}
