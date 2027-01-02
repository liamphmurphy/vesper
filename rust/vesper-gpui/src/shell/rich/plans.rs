use super::*;
use crate::shell::style as hig;
use controls::{State, chip};
use planning::*;
use special::*;

pub(super) fn estimate(base: Div, v: &RbEstimate) -> Div {
    use planning::{
        rb_estimate_format_cost as cost, rb_estimate_format_minutes_range as time,
        rb_estimate_format_tokens as tokens, rb_estimate_total_text as total,
    };
    let t = v.totals();
    let totals = row()
        .child(strong("Total"))
        .children(
            total(t.agent_minutes.as_ref().map(time), t.partial.agent_time)
                .map(|s| pill(format!("Agent · {s}"), BLUE)),
        )
        .children(
            total(t.review_minutes.as_ref().map(time), t.partial.review)
                .map(|s| pill(format!("Review · {s}"), VIOLET)),
        )
        .children(
            total(t.tokens.map(tokens), t.partial.tokens)
                .map(|s| pill(format!("{s} tokens"), MUTED)),
        )
        .children(total(t.cost_usd.map(cost), t.partial.cost).map(|s| pill(s, GREEN)));
    let max = v
        .items
        .iter()
        .filter_map(|i| i.agent_minutes.as_ref())
        .map(|r| r.high)
        .fold(0., f64::max);
    title(base, &v.title)
        .child(totals)
        .children(v.items.iter().map(|i| {
            let mut cell = stack()
                .pt_2()
                .gap_1()
                .border_t_1()
                .border_color(rgb(BORDER))
                .child(
                    row()
                        .child(strong(i.task.clone()).flex_1())
                        .children(i.risk.map(|r| {
                            pill(
                                format!("{} risk", rb_estimate_risk_label(r)),
                                match r {
                                    RbEstimateRisk::High => RED,
                                    RbEstimateRisk::Medium => GOLD,
                                    _ => GREEN,
                                },
                            )
                        })),
                )
                .child(
                    row()
                        .children(
                            i.agent_minutes
                                .as_ref()
                                .map(|a| pill(format!("Agent · {}", time(a)), BLUE)),
                        )
                        .children(
                            i.review_minutes
                                .as_ref()
                                .map(|a| pill(format!("Review · {}", time(a)), VIOLET)),
                        )
                        .children(i.tokens.map(|t| muted(format!("{} tokens", tokens(t)))))
                        .children(i.cost_usd.map(|t| muted(cost(t)))),
                );
            if let Some(a) = &i.agent_minutes
                && max > 0.
            {
                cell = cell.child(meter(&[
                    (a.low, BLUE),
                    (a.high - a.low, hig::BLUE),
                    (max - a.high, BORDER),
                ]))
            }
            cell.children(i.note.clone().map(muted))
        }))
        .children(v.notes.clone().map(muted))
}
pub(super) fn positions(base: Div, v: &RbPositions) -> Div {
    let tone = |s| match s {
        RbStanceSide::ForSide => GREEN,
        RbStanceSide::Against => RED,
        RbStanceSide::Mixed => GOLD,
        _ => BLUE,
    };
    title(base, &v.title)
        .children(v.question.clone())
        .child(muted(v.tally_text()))
        .child(meter(
            &v.tally()
                .iter()
                .map(|t| (t.count as f64, tone(t.side)))
                .collect::<Vec<_>>(),
        ))
        .children(v.positions.iter().map(|p| {
            row().items_start().child(pill(p.initials(), VIOLET)).child(
                stack()
                    .gap_1()
                    .flex_1()
                    .child(
                        row()
                            .child(strong(p.who.clone()))
                            .child(pill(p.stance.label.clone(), tone(p.stance.side)))
                            .children(p.confidence.map(|n| muted(format!("{n}%")))),
                    )
                    .children(p.summary.clone()),
            )
        }))
        .children(v.verdict.clone().map(|t| section().child(strong(t))))
}

pub(super) fn annotate(
    base: Div,
    v: &RbAnnotate,
    state: &Entity<State>,
    s: &State,
    reply: Option<&Reply>,
    cx: &App,
) -> Div {
    // The coordinate overlay remains usable offline, without fetching untrusted image URLs.
    let mut plot = div()
        .relative()
        .h(px(185.))
        .rounded_md()
        .bg(rgb(hig::SUNKEN))
        .overflow_hidden();
    let mut base = title(base, &v.title);
    if let Some((picture, control)) = reply.and_then(|r| r.picture(&v.image, 0, cx)) {
        if let Some(image) = picture {
            if let Ok((width, height)) = image::ImageReader::with_format(
                std::io::Cursor::new(image.bytes()),
                image::ImageFormat::Png,
            )
            .into_dimensions()
            {
                plot = div()
                    .relative()
                    .w_full()
                    .aspect_ratio(width as f32 / height as f32)
                    .overflow_hidden()
                    .child(img(image).absolute().inset_0().size_full());
            }
        } else {
            base = base.child(control)
        }
    } else if safe_link(&v.image) {
        base = base.child(external("image", "Open original image", &v.image))
    } else {
        base = base.child(muted("Image unavailable · showing marker positions".into()))
    }
    for (i, m) in v.marks.iter().enumerate() {
        let active = i == s.index;
        let color = if active { GOLD } else { BLUE };
        if let (Some(w), Some(h)) = (m.w, m.h) {
            plot = plot.child(
                div()
                    .absolute()
                    .left(relative(m.x as f32))
                    .top(relative(m.y as f32))
                    .w(relative(w as f32))
                    .h(relative(h as f32))
                    .border_1()
                    .border_color(rgb(color)),
            )
        }
        plot = plot.child(
            div()
                .absolute()
                .left(relative(m.x.min(0.90) as f32))
                .top(relative(m.y.min(0.84) as f32))
                .child(chip(
                    ("pin", i),
                    (i + 1).to_string(),
                    active,
                    state,
                    move |s| s.index = i,
                )),
        );
    }
    base.child(plot)
        .children(v.marks.iter().enumerate().map(|(i, m)| {
            row()
                .child(chip(
                    ("annotation", i),
                    m.label.clone().unwrap_or_else(|| format!("{}", i + 1)),
                    s.index == i,
                    state,
                    move |s| s.index = i,
                ))
                .child(div().flex_1().child(m.note.clone()))
        }))
}
pub(super) fn external(id: impl Into<ElementId>, caption: &str, url: &str) -> AnyElement {
    if !safe_link(url) {
        return muted(caption.to_owned()).into_any_element();
    }
    let url = url.to_owned();
    div()
        .id(id)
        .tab_index(0)
        .role(Role::Link)
        .aria_label(caption.to_owned())
        .focus(|v| v.border_2().border_color(rgb(BLUE)))
        .cursor_pointer()
        .text_color(rgb(BLUE))
        .text_size(px(13.))
        .child(format!("{caption} ↗"))
        .on_click(move |_, _, cx| cx.open_url(&url))
        .into_any_element()
}
#[derive(IntoElement)]
struct Comparison(Arc<Image>, Arc<Image>);
pub(in crate::shell) fn comparison(before: Arc<Image>, after: Arc<Image>) -> impl IntoElement {
    Comparison(before, after)
}
impl RenderOnce for Comparison {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui_component::slider::{Slider, SliderEvent, SliderState};
        let mode = w.use_keyed_state("compare-mode", cx, |_, _| (false, 0.5f32));
        let slider = w.use_keyed_state("compare-percent", cx, |_, cx| {
            let slider = cx.entity();
            mode.update(cx, |_, cx| {
                cx.subscribe(&slider, |state, _, e: &SliderEvent, cx| {
                    if let SliderEvent::Change(v) = e {
                        state.1 = v.start();
                        cx.notify()
                    }
                })
                .detach()
            });
            SliderState::new()
                .min(0.)
                .max(1.)
                .step(0.01)
                .default_value(0.5)
        });
        let viewer = viewer::Viewer::new(w, cx);
        let (wipe, fraction) = *mode.read(cx);
        let h = if viewer.full {
            (f32::from(viewer.size.height) - 155.).max(180.)
        } else {
            250.
        };
        let action = mode.clone();
        let reset = mode.clone();
        let reset_slider = slider.clone();
        use gpui_component::menu::{DropdownMenu, PopupMenuItem};
        let header = row()
            .flex_wrap()
            .child(viewer::heading(
                "Comparison",
                "Two images",
                gpui_kit_assets::IconName::Columns2,
            ))
            .child(
                Button::new("compare-toggle")
                    .small()
                    .label(if wipe { "Split" } else { "Wipe" })
                    .on_click(move |_, w, cx| {
                        action.update(cx, |s, _| s.0 = !s.0);
                        w.refresh()
                    }),
            )
            .child(viewer.button())
            .child(viewer::more().dropdown_menu_with_anchor(
                Anchor::TopRight,
                move |menu, _, _| {
                    let slider = reset_slider.clone();
                    let mode = reset.clone();
                    menu.item(
                        PopupMenuItem::new("Center divider").on_click(move |_, w, cx| {
                            slider.update(cx, |s, cx| s.set_value(0.5, w, cx));
                            mode.update(cx, |s, _| s.1 = 0.5);
                            w.refresh()
                        }),
                    )
                },
            ));
        let mut d = section().child(header);
        if wipe {
            let fraction = fraction.clamp(0.001, 1.);
            let mut control = row()
                .flex_wrap()
                .child(muted(format!("Divider · {:.0}%", fraction * 100.)));
            for (label, change) in [("Move left", -0.1), ("Move right", 0.1)] {
                let target = slider.clone();
                let state = mode.clone();
                control = control.child(Button::new(label).small().label(label).on_click(
                    move |_, w, cx| {
                        let value = (fraction + change).clamp(0., 1.);
                        target.update(cx, |s, cx| s.set_value(value, w, cx));
                        state.update(cx, |s, cx| {
                            s.1 = value;
                            cx.notify()
                        });
                        w.refresh()
                    },
                ));
            }
            d = d.child(control);
            d = d
                .child(
                    hig::preview(self.1, h)
                        .relative()
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .overflow_hidden()
                                .h_full()
                                .w(relative(fraction))
                                .child(hig::preview(self.0, h).w(relative(1. / fraction))),
                        )
                        .child(
                            div()
                                .absolute()
                                .left(relative(fraction))
                                .w(px(2.))
                                .h_full()
                                .bg(rgb(BLUE)),
                        ),
                )
                .child(Slider::new(&slider).bg(rgb(BLUE)));
        } else {
            d = d.child(
                row()
                    .child(div().flex_1().min_w_0().child(hig::preview(self.0, h)))
                    .child(div().flex_1().min_w_0().child(hig::preview(self.1, h))),
            )
        }
        viewer.wrap(d, cx)
    }
}
pub(super) fn pictures(
    base: Div,
    v: &comparisons::RbCompareImagesSpec,
    reply: Option<&Reply>,
    w: &Window,
    cx: &App,
) -> Div {
    let mut d = title(base, &v.title).children(v.subtitle.clone().map(muted));
    let mut images = vec![];
    let mut pair = row().items_start();
    for (i, (src, label)) in [(&v.before, &v.before_label), (&v.after, &v.after_label)]
        .into_iter()
        .enumerate()
    {
        let item = section().flex_1().child(strong(label.clone()));
        let image = match reply {
            Some(r) => r.picture(&src.raw, i, cx),
            None => replies::note_picture(&src.raw, i, w, cx),
        };
        pair = pair.child(match image {
            Some((Some(image), _)) => {
                images.push(image);
                item
            }
            Some((None, control)) => item.child(control),
            None => item.child(muted("Image unavailable".into())),
        });
    }
    d = d.child(pair);
    if let [before, after] = images.as_slice() {
        d = d.child(comparison(before.clone(), after.clone()))
    }
    d
}
