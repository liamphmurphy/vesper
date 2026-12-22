//! Compositions are native rich cards. Only the presentation and local
//! controls live here. The same wire tree is used for resource binding.
use super::*;
use controls::{State, chip};
use special::{row, stack, strong};
use vesper_client_rich_blocks::composed::{self as ui, Document, Node as Part, Resource, Values};
mod inputs;
mod layout;
mod plots;

pub(super) struct Layout {
    doc: Document,
    defaults: Values,
    unlinked: std::collections::BTreeSet<usize>,
    streaming: bool,
}

impl Layout {
    pub(super) fn parse(source: &str, streaming: bool) -> Result<Self, String> {
        let doc = ui::parse(source, streaming)?;
        let defaults = match ui::initial(&doc) {
            Ok(values) => values,
            // While the next choice is arriving, keep completed siblings visible.
            Err(_) if streaming => {
                let mut values = Values::new();
                doc.root.walk(&mut |n| {
                    if n.tag == "State"
                        && let Some(value) = ui::option_value(n)
                    {
                        values.insert(n.get("name").into(), value);
                    }
                });
                values
            }
            Err(error) => return Err(error),
        };
        Ok(Self {
            unlinked: ui::unlinked_controls(&doc),
            doc,
            defaults,
            streaming,
        })
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render(
        &self,
        base: Div,
        state: &Entity<State>,
        s: &State,
        reply: Option<&Reply>,
        live_turn: bool,
        width: f32,
        w: &mut Window,
        cx: &mut App,
    ) -> Div {
        let mut values = self.defaults.clone();
        for (k, v) in &s.ui_values {
            if let Some(value) = values.get_mut(k) {
                *value = *v;
            }
        }
        let view = View {
            layout: self,
            state,
            s,
            values,
            reply,
            pending_resources: self.streaming || live_turn,
        };
        view.children(base, &self.doc.root, width, w, cx)
    }
}

struct View<'a> {
    layout: &'a Layout,
    state: &'a Entity<State>,
    s: &'a State,
    values: Values,
    reply: Option<&'a Reply>,
    pending_resources: bool,
}

fn money(value: f64) -> String {
    let digits = format!("{:.0}", value.abs());
    let mut out = String::from(if value < 0. { "−$" } else { "$" });
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn formatted(n: &Part, v: f64) -> String {
    let mut text = if n.get("format") == "currency" {
        money(v)
    } else {
        interactive::cards::rb_format_number(v, 2)
    };
    text.push_str(n.get("suffix"));
    text
}

impl View<'_> {
    fn children(&self, mut base: Div, n: &Part, width: f32, w: &mut Window, cx: &mut App) -> Div {
        let mut first = n.id == 0;
        for child in n.children.iter().filter(|child| self.visible(child)) {
            // Keep the parent source menu clear of buttons at the trailing edge.
            let inset = if first
                && matches!(
                    child.tag.as_str(),
                    "Stepper" | "Choice" | "Toggle" | "Slider"
                ) {
                40.
            } else {
                0.
            };
            let mut part = self
                .node(child, (width - inset).max(1.), w, cx)
                .pr(px(inset));
            if first
                && matches!(
                    child.tag.as_str(),
                    "Chart" | "Diagram" | "Map" | "Timeline" | "Itinerary"
                )
            {
                part = part.pt(px(20.));
            }
            base = base.child(part);
            first = false;
        }
        base
    }

    fn visible(&self, n: &Part) -> bool {
        match n.tag.as_str() {
            "State" => false,
            "When" => ui::shows(n, &self.values),
            _ => true,
        }
    }

    fn node(&self, n: &Part, width: f32, w: &mut Window, cx: &mut App) -> Div {
        let id = n.id;
        // Scope both the render-time state and the eventual element tree.
        let content = w.with_id(("component", id), |w| self.content(n, width, w, cx));
        div().min_w_0().w_full().child(
            div()
                .id(("component", id))
                .min_w_0()
                .w_full()
                .child(content),
        )
    }

    fn content(&self, n: &Part, width: f32, w: &mut Window, cx: &mut App) -> Div {
        let id = n.id;
        let data = self.layout.doc.resources.get(&id);
        let label = n.get("label").to_owned();
        if self.layout.unlinked.contains(&id) {
            let title = if label.is_empty() {
                n.get("bind")
            } else {
                &label
            };
            let status = if self.layout.streaming {
                "Loading…"
            } else {
                "No linked result"
            };
            return row()
                .child(muted(format!("{title} · {status}")))
                .debug_selector(move || format!("ui-unlinked-{id}"));
        }
        if let Some(part) = self.presentation(n, width, w, cx) {
            return part;
        }
        match n.tag.as_str() {
            "#" => div().child(markdown_view(
                ("prose", id),
                n.text
                    .lines()
                    .map(str::trim_start)
                    .collect::<Vec<_>>()
                    .join("\n"),
                BASIC.clone(),
            )),
            "Column"
                if width >= 285. * (f32::from(w.rem_size()) / 16.).max(1.)
                    && n.children.len() >= 2
                    && n.children[0].tag == "Image"
                    && n.children[1].text.starts_with('#') =>
            {
                let size = (width * 0.48).min(185.);
                let mut intro = stack().gap_1().flex_1();
                for child in n.children[1..].iter().filter(|child| self.visible(child)) {
                    intro = intro.child(self.node(child, width - size - 14., w, cx));
                }
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().w(px(size)).flex_none().child(self.node(
                        &n.children[0],
                        size,
                        w,
                        cx,
                    )))
                    .child(intro)
            }
            "Row" | "Grid" => {
                let visible: Vec<_> = n
                    .children
                    .iter()
                    .filter(|child| self.visible(child))
                    .collect();
                let limit = n
                    .get("columns")
                    .parse::<usize>()
                    .unwrap_or(n.children.len())
                    .clamp(1, 4);
                let mut wide = false;
                for child in &visible {
                    child.walk(&mut |node| {
                        wide |= matches!(
                            node.tag.as_str(),
                            "Chart" | "Diagram" | "Map" | "Timeline" | "Weather" | "Itinerary"
                        )
                    });
                }
                let min = if wide {
                    350.
                } else if visible
                    .iter()
                    .all(|n| matches!(n.tag.as_str(), "Slider" | "Choice" | "Stepper" | "Toggle"))
                {
                    180.
                } else {
                    155.
                };
                let min = min * (f32::from(w.rem_size()) / 16.).max(1.);
                let cols = limit.min(((width + 14.) / (min + 14.)).floor().max(1.) as usize);
                let mut group = stack().gap_3();
                let size = (width - 14. * (cols - 1) as f32) / cols as f32;
                for line in visible.chunks(cols) {
                    let mut strip = div().flex().gap(px(14.)).items_start().min_w_0();
                    for part in line {
                        strip = strip
                            .child(div().flex_1().min_w_0().child(self.node(part, size, w, cx)));
                    }
                    group = group.child(strip);
                }
                group
            }
            "Tabs" => {
                let mut bar = row().border_b_1().border_color(rgb(hig::LINE));
                let index = self
                    .s
                    .ui_tabs
                    .get(&id)
                    .copied()
                    .unwrap_or_default()
                    .min(n.children.len().saturating_sub(1));
                for (i, tab) in n.children.iter().enumerate() {
                    let active = index == i;
                    bar = bar.child(
                        div()
                            .pb_1()
                            .border_b_2()
                            .border_color(if active {
                                rgb(hig::VIOLET)
                            } else {
                                gpui::transparent_black().into()
                            })
                            .child(
                                chip(
                                    ("tab", i),
                                    tab.get("label").to_owned(),
                                    false,
                                    self.state,
                                    move |s| {
                                        s.ui_tabs.insert(id, i);
                                    },
                                )
                                .ghost()
                                .debug_selector(move || format!("ui-tab-{i}")),
                            ),
                    );
                }
                stack().child(bar).children(
                    n.children
                        .get(index)
                        .map(|part| self.node(part, width, w, cx)),
                )
            }
            "Caption" => self.children(stack().text_sm().text_color(rgb(MUTED)), n, width, w, cx),
            "Callout" => row()
                .flex_nowrap()
                .items_start()
                .child(
                    strong(match n.get("icon") {
                        "umbrella" => "☂",
                        "tip" => "✦",
                        "warning" => "⚠",
                        "success" => "✓",
                        _ => "ⓘ",
                    })
                    .text_color(rgb(layout::tone(n.get("tone")).unwrap_or(
                        match n.get("icon") {
                            "warning" => hig::ORANGE,
                            "success" => hig::GREEN,
                            _ => hig::BLUE,
                        },
                    ))),
                )
                .child(self.children(stack().flex_1(), n, width - 24., w, cx)),
            "Metric" | "Rating" => {
                let Some(value) = ui::eval(n.get("value"), &self.values) else {
                    return div().child(muted(format!("{label} unavailable")));
                };
                let mut metric = row().child(muted(label));
                if n.tag == "Rating" {
                    let max = ui::eval(n.get("max"), &self.values).unwrap_or(5.);
                    if max <= 0. {
                        return metric;
                    }
                    metric = metric.child(strong(format!("{value} / {max}"))).child(
                        div()
                            .w_full()
                            .rounded_full()
                            .h(px(5.))
                            .bg(rgb(hig::LINE))
                            .child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .w(relative((value / max).clamp(0., 1.) as f32))
                                    .bg(rgb(hig::VIOLET)),
                            ),
                    );
                } else {
                    metric = metric.child(
                        strong(formatted(n, value))
                            .text_size(rems(1.8))
                            .debug_selector(move || format!("ui-metric-{id}-{value:.0}")),
                    );
                }
                metric
            }
            "Slider" => self.slider(n, w, cx),
            "Chart"
                if n.props.len() == 1 && n.props.contains_key("data") && n.children.is_empty() =>
            {
                plots::savings(n, &self.values, w, cx)
            }
            "Chart" | "Timeline" | "Diagram" | "Map" | "Itinerary" => self.visual(n, w, cx),
            "Stepper" | "Toggle" | "Choice" | "Reset" => self.input(n),
            "Weather" => plots::forecast(self, n, data, width, w, cx),
            "Image" => {
                let (url, source, title) = match data {
                    Some(Resource::Artwork {
                        url, source, title, ..
                    }) => (url.as_str(), source.as_str(), title.as_str()),
                    _ => (n.get("url"), "", n.get("query")),
                };
                if !url.starts_with("https://") || !safe_link(url) {
                    if self.pending_resources && n.get("url").is_empty() {
                        return media_cards::loading_image(
                            title,
                            n.get("aspect"),
                            n.get("fit"),
                            w,
                            cx,
                        );
                    }
                    return self.unavailable(title, "Artwork");
                }
                let image = media_cards::inline_image(
                    url,
                    source,
                    title,
                    n.get("aspect"),
                    n.get("fit"),
                    self.reply,
                    w,
                    cx,
                );
                if let Some(Resource::Artwork { artist, .. }) = data
                    && source == url
                    && !artist.is_empty()
                {
                    stack().child(image).child(muted(artist.clone()))
                } else {
                    image
                }
            }
            "Tracks" => {
                let Some(Resource::Artwork {
                    title,
                    source,
                    tracks,
                    ..
                }) = data
                else {
                    return self.unavailable(n.get("album"), "Tracks");
                };
                let mut list = stack()
                    .debug_selector(|| "ui-tracks".into())
                    .child(strong(title.clone()));
                for (i, t) in tracks.iter().take(50).enumerate() {
                    list = list.child(
                        row()
                            .flex_nowrap()
                            .items_start()
                            .child(muted((i + 1).to_string()))
                            .child(div().flex_1().min_w_0().child(t.clone())),
                    );
                }
                if tracks.is_empty() {
                    list = list.child(muted("Track list unavailable".into()));
                }
                if safe_link(source) {
                    let url = source.clone();
                    list = list.child(
                        Button::new(("listen", id))
                            .small()
                            .ghost()
                            .label("Apple Music ↗")
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    );
                }
                list
            }
            _ => self.children(stack(), n, width, w, cx),
        }
    }

    fn visual(&self, n: &Part, w: &mut Window, cx: &mut App) -> Div {
        let (kind, source) = match ui::visual_source(n, &self.values) {
            Ok(spec) => spec,
            Err(_) if self.layout.streaming => return self.unavailable(&n.tag, ""),
            Err(error) => return div().child(muted(error.into())),
        };
        // Cache only the current geometry. Dragging a slider must not accumulate
        // a separate interaction state or a permanent image for every value.
        let mut key = DefaultHasher::new();
        (kind, &source, self.layout.streaming).hash(&mut key);
        let cached = w.use_keyed_state(("ui-visual", key.finish()), cx, |_, _| {
            card::embedded(kind, &source, self.layout.streaming)
        });
        let Some(card) = cached.read(cx).clone() else {
            return self.unavailable(&n.tag, "");
        };
        let entity = if let Some(child) = self.s.ui_children.get(&n.id) {
            child.clone()
        } else {
            let child = cx.new(|_| State::default());
            self.state.update(cx, |s, _| {
                s.ui_children.insert(n.id, child.clone());
            });
            child
        };
        let id = n.id;
        let reply = if self.layout.streaming {
            None
        } else {
            self.reply.cloned()
        };
        let target = card::Target::Embedded(entity, reply);
        div()
            .w_full()
            .min_w_0()
            .debug_selector(move || format!("ui-{kind}-{id}"))
            .child(card::View(card, Some(target)))
    }

    fn unavailable(&self, title: &str, what: &str) -> Div {
        let status = if self.pending_resources {
            "Loading…"
        } else {
            "unavailable"
        };
        div()
            .min_w_0()
            .child(muted(format!("{title} · {what} {status}")))
    }

    fn slider(&self, n: &Part, w: &mut Window, cx: &mut App) -> Div {
        use gpui_component::slider::{Slider, SliderEvent, SliderState};
        let name = n.get("bind").to_owned();
        let (Some(range), Some(&value)) = (ui::Range::read(n), self.values.get(&name)) else {
            return div().child(muted("Check slider limits".into()));
        };
        let slider = w.use_keyed_state(("input", self.s.ui_reset), cx, |_, cx| {
            let entity = cx.entity();
            self.state.update(cx, |_, cx| {
                cx.subscribe(&entity, move |s, _, e: &SliderEvent, cx| {
                    if let SliderEvent::Change(v) = e {
                        s.ui_values
                            .insert(name.clone(), range.snap(v.start() as f64));
                        cx.notify();
                    }
                })
                .detach();
            });
            SliderState::new()
                .min(range.min as f32)
                .max(range.max as f32)
                .step(range.step as f32)
                .default_value(value as f32)
        });
        let id = n.id;
        stack()
            .gap_1()
            .child(
                row()
                    .justify_between()
                    .child(muted(n.get("label").to_owned()))
                    .child(strong(formatted(n, value))),
            )
            .child(
                div()
                    .w_full()
                    .child(
                        Slider::new(&slider)
                            .accessibility_label(n.get("label").to_owned())
                            .bg(rgb(hig::VIOLET)),
                    )
                    .debug_selector(move || format!("ui-slider-{id}")),
            )
    }
}
