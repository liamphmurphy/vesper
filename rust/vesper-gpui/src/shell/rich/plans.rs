use super::*;
use crate::shell::style as hig;
use controls::{State, chip};
use interactive::{
    briefing::RbBriefing, itinerary::RbItinerary, recipe::RbRecipe, week::RbWeek,
    workout::RbWorkout,
};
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
pub(super) fn decision(base: Div, v: &RbDecision) -> Div {
    title(base, &v.title)
        .children(v.question.clone())
        .children(v.options.iter().map(|o| {
            let mut item = section()
                .gap_1()
                .when(o.chosen, |a| a.border_color(rgb(hig::GREEN)))
                .child(
                    row()
                        .child(strong(o.name.clone()).flex_1())
                        .when(o.chosen, |a| a.child(pill("Chosen", GREEN))),
                );
            for (sign, color, list) in [("+", GREEN, &o.pros), ("−", RED, &o.cons)] {
                item = item.children(list.iter().map(|s| {
                    row()
                        .items_start()
                        .child(strong(sign).text_color(rgb(color)))
                        .child(div().flex_1().child(s.clone()))
                }));
            }
            item
        }))
        .children(v.rationale.clone())
        .child(
            row()
                .children(v.confidence.map(|n| pill(format!("{n}% confidence"), BLUE)))
                .children(v.review_in_days.map(|_| pill(v.review_label(), GOLD))),
        )
        .children(
            v.kill_criteria
                .clone()
                .map(|t| muted(format!("Reconsider if {t}"))),
        )
        .children(v.path.clone().map(mono))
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
        .cursor_pointer()
        .text_color(rgb(BLUE))
        .text_size(px(13.))
        .child(format!("{caption} ↗"))
        .on_click(move |_, _, cx| cx.open_url(&url))
        .into_any_element()
}
pub(super) fn briefing(base: Div, v: &RbBriefing, reply: Option<&Reply>, cx: &App) -> Div {
    title(base, &v.title)
        .children(v.subtitle.clone().map(muted))
        .children(v.items.iter().enumerate().map(|(i, b)| {
            let color = b
                .accent
                .as_ref()
                .and_then(|s| s.strip_prefix('#'))
                .filter(|s| s.len() == 6)
                .and_then(|s| u32::from_str_radix(s, 16).ok())
                .unwrap_or([BLUE, VIOLET, GREEN][i % 3]);
            let mut item = section()
                .border_l_2()
                .border_color(rgb(color))
                .child(
                    row()
                        .children(b.tag.clone().map(|t| pill(t, color)))
                        .children(b.meta.clone().map(muted)),
                )
                .child(strong(b.headline.clone()).text_size(px(if i == 0 { 19. } else { 16. })))
                .children(b.summary.clone())
                .children(b.highlights.iter().map(|t| {
                    row()
                        .child(strong("•").text_color(rgb(color)))
                        .child(div().flex_1().child(t.clone()))
                }));
            if let Some(url) = b.url.as_ref() {
                item = item
                    .child(external(
                        ("article", i),
                        b.source.as_deref().unwrap_or("Read more"),
                        url,
                    ))
                    .children(
                        reply.and_then(|r| r.save_link(format!("save-briefing-{i}"), url, cx)),
                    );
            } else {
                item = item.children(b.source.clone().map(muted))
            }
            item.children(
                b.image
                    .as_ref()
                    .filter(|u| safe_link(u))
                    .map(|url| external(("photo", i), "View image", url)),
            )
        }))
}
pub(super) fn recipe(base: Div, v: &RbRecipe, state: &Entity<State>, s: &State) -> Div {
    let servings = v
        .servings
        .map(|n| if s.index == 0 { n } else { s.index as i64 });
    let mut info = row()
        .children(v.total_minutes().map(|n| pill(format!("{n} min"), BLUE)))
        .children(v.tags.iter().map(|t| pill(t.clone(), GREEN)));
    if let Some(n) = servings {
        info = info
            .child(chip("less", "−", false, state, move |s| {
                s.index = (n - 1).max(1) as usize
            }))
            .child(strong(format!("{n} servings")))
            .child(chip("more", "+", false, state, move |s| {
                s.index = (n + 1).min(999) as usize
            }))
    }
    title(base, &v.title)
        .child(info)
        .child(row().child(strong("Ingredients")).child(copy(
            "shopping-list",
            "Copy shopping list",
            v.shopping_list(servings),
        )))
        .children(v.ingredients.iter().enumerate().map(|(i, item)| {
            row()
                .child(toggle(
                    i,
                    if s.toggled.contains(&i) {
                        "✓".into()
                    } else {
                        "○".into()
                    },
                    state,
                    s,
                ))
                .child(
                    div()
                        .flex_1()
                        .when(s.toggled.contains(&i), |v| {
                            v.text_color(rgb(MUTED)).line_through()
                        })
                        .child(v.line(item.clone(), servings)),
                )
        }))
        .child(strong("Steps"))
        .children(v.steps.iter().enumerate().map(|(i, step)| {
            row()
                .items_start()
                .child(pill((i + 1).to_string(), GOLD))
                .child(div().flex_1().child(step.text.clone()))
                .children(step.minutes.map(|n| pill(format!("{n} min"), BLUE)))
        }))
        .when(!v.nutrition.is_empty(), |b| {
            b.child(muted(v.nutrition_line()))
        })
}
pub(super) fn workout(base: Div, v: &RbWorkout, state: &Entity<State>, s: &State) -> Div {
    let mut id = 0;
    let count = s.toggled.len();
    title(base, &v.title)
        .child(strong(format!(
            "{count} of {} sets completed",
            v.total_sets()
        )))
        .child(meter(&[
            (count as f64, GREEN),
            (v.total_sets() as f64 - count as f64, BORDER),
        ]))
        .children(v.exercises.iter().enumerate().map(|(i, e)| {
            let mut sets = row();
            for (j, _) in e.sets.iter().enumerate() {
                let check = if s.toggled.contains(&id) { "✓ " } else { "" };
                sets = sets.child(toggle(
                    id,
                    format!("{check}{}", e.chip_label(j as i64)),
                    state,
                    s,
                ));
                id += 1;
            }
            section()
                .child(
                    row()
                        .child(strong(e.name.clone()).flex_1())
                        .child(muted(e.summary())),
                )
                .child(sets)
                .children(e.note.clone())
                .child(muted(format!("Rest · {} s", v.rest_for_exercise(i as i64))))
        }))
}
pub(super) fn itinerary(base: Div, v: &RbItinerary, state: &Entity<State>, s: &State) -> Div {
    let mut base = controls::tabs(
        title(base, &v.title),
        v.days.iter().enumerate().map(|(i, _)| v.heading(i as i64)),
        state,
        s,
    );
    if let Some(day) = v.days.get(s.index) {
        base = base.children(day.items.iter().map(|item| {
            row()
                .items_start()
                .children(item.time.clone().map(|t| mono(t).w(px(62.))))
                .child(
                    stack()
                        .flex_1()
                        .gap_1()
                        .pl_3()
                        .border_l_2()
                        .border_color(rgb(hig::BLUE))
                        .child(
                            row()
                                .child(pill(item.kind.wire_name(), BLUE))
                                .child(strong(item.title.clone())),
                        )
                        .children(item.place.clone().map(muted))
                        .children(item.note.clone())
                        .children(item.confirmation.clone().map(mono)),
                )
        }))
    }
    base
}
pub(super) fn week(base: Div, v: &RbWeek) -> Div {
    let mut events = v
        .events
        .iter()
        .map(|e| (e, false))
        .chain(v.suggestions.iter().map(|e| (e, true)))
        .collect::<Vec<_>>();
    events.sort_by_key(|(e, _)| &e.start);
    let mut day = None;
    let mut base = title(base, &v.title).children(v.time_zone.clone().map(muted));
    for (event, proposed) in events {
        let (date, time) = event.start.split_once('T').unwrap_or((&event.start, ""));
        if day != Some(date) {
            base = base.child(strong(date.to_owned()).text_color(rgb(BLUE)));
            day = Some(date)
        }
        let mut span = if event.all_day {
            "All day".into()
        } else {
            time.chars().take(5).collect::<String>()
        };
        if let Some(end) = &event.end
            && !event.all_day
        {
            span.push_str(" – ");
            span.extend(
                end.split_once('T')
                    .map_or(end.as_str(), |(_, t)| t)
                    .chars()
                    .take(5),
            )
        }
        base = base.child(
            row()
                .child(mono(span).w(px(114.)))
                .child(
                    stack()
                        .flex_1()
                        .pl_2()
                        .gap_1()
                        .border_l_2()
                        .border_color(rgb(if proposed { GOLD } else { BLUE }))
                        .child(strong(event.title.clone()))
                        .children(event.note.clone().map(muted)),
                )
                .when(proposed, |r| r.child(pill("Suggested", GOLD))),
        );
    }
    base
}

#[derive(IntoElement)]
struct Comparison(Arc<Image>, Arc<Image>);
pub(in crate::shell) fn comparison(before: Arc<Image>, after: Arc<Image>) -> impl IntoElement {
    Comparison(before, after)
}
impl RenderOnce for Comparison {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui_component::slider::{Slider, SliderEvent, SliderState};
        let mode = w.use_keyed_state("compare-mode", cx, |_, _| (false, false, 0.5f32));
        let slider = w.use_keyed_state("compare-percent", cx, |_, cx| {
            let slider = cx.entity();
            mode.update(cx, |_, cx| {
                cx.subscribe(&slider, |state, _, e: &SliderEvent, cx| {
                    if let SliderEvent::Change(v) = e {
                        state.2 = v.start();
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
        let (wipe, large, fraction) = *mode.read(cx);
        let h = if large { 560. } else { 250. };
        let mut header = row().flex_wrap();
        for (i, name) in [
            if wipe { "Side by side" } else { "Wipe" },
            if large { "Fit" } else { "Enlarge" },
        ]
        .into_iter()
        .enumerate()
        {
            let state = mode.clone();
            header = header.child(Button::new(name).small().label(name).on_click(
                move |_, w, cx| {
                    state.update(cx, |s, _| if i == 0 { s.0 = !s.0 } else { s.1 = !s.1 });
                    w.refresh()
                },
            ));
        }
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
                            s.2 = value;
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
        d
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
pub(super) fn products(
    base: Div,
    v: &cards::RbProductSpec,
    reply: Option<&Reply>,
    cx: &App,
) -> Div {
    title(base, &v.title).children(v.items.iter().enumerate().map(|(i, item)| {
        section()
            .child(
                row()
                    .child(strong(item.name.clone()).flex_1())
                    .children(item.price.clone().map(|t| pill(t, GREEN)))
                    .children(item.rating.clone().map(|t| pill(t, GOLD)))
                    .children(item.badge.clone().map(|t| pill(t, BLUE))),
            )
            .children(item.description.clone())
            .children(item.specs.iter().cloned().map(muted))
            .child(
                row()
                    .children(
                        item.url
                            .as_ref()
                            .map(|u| external(("product", i), "View product", u)),
                    )
                    .children(reply.and_then(|r| {
                        r.save_link(format!("save-product-{i}"), item.url.as_ref()?, cx)
                    }))
                    .children(
                        item.image
                            .as_ref()
                            .map(|u| external(("image", i), "Open photo", u)),
                    ),
            )
    }))
}
pub(super) fn gallery(base: Div, v: &cards::RbGallerySpec) -> Div {
    title(base, &v.title).child(row().items_start().children(v.items.iter().enumerate().map(
        |(i, item)| {
            section()
                .min_w(px(158.))
                .flex_1()
                .child(
                    row()
                        .child(pill((i + 1).to_string(), BLUE))
                        .children(item.source.clone().map(muted)),
                )
                .children(item.caption.clone().map(strong))
                .child(
                    row()
                        .children(
                            item.image
                                .as_ref()
                                .map(|u| external(("image", i), "Open image", u)),
                        )
                        .children(
                            item.url
                                .as_ref()
                                .map(|u| external(("source", i), "Source", u)),
                        ),
                )
        },
    )))
}
