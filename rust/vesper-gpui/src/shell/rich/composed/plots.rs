use super::*;
use serde_json::json;

static SKY: LazyLock<Arc<Image>> = LazyLock::new(|| story::svg_art(include_str!("landscape.svg")));

fn plot(base: Div, data: Value, state: &Entity<State>, s: &State) -> Div {
    let Ok(spec) = charts::parse_rb_chart(data.to_string()) else {
        return base.child(muted("Chart unavailable".into()));
    };
    let diagram = visual::chart(&spec);
    displays::chart(base, &spec, diagram.as_ref(), state, s)
}

pub(super) fn savings(n: &Part, values: &Values, w: &mut Window, cx: &mut App) -> Div {
    let Some(points) = ui::projection(n.get("data"), values) else {
        return div().child(muted("Check the projection inputs".into()));
    };
    let state = w.use_keyed_state("projection", cx, |_, _| State::default());
    let s = state.read(cx).clone();
    let year = s.cursor.unwrap_or(points.len() - 1).min(points.len() - 1);
    let point = points[year];
    let data = json!({
        "type":"line",
        "categories":(0..points.len()).map(|y|if y==0 {"Now".into()} else {format!("{y} yr")}).collect::<Vec<_>>(),
        "y":{"unit":"$"},
        "series":[
            {"name":"Deposits","values":points.iter().map(|p|p.paid).collect::<Vec<_>>()},
            {"name":"Balance","values":points.iter().map(|p|p.total).collect::<Vec<_>>()}
        ]
    });
    let summary = row()
        .child(muted(format!("{} deposited", money(point.paid))))
        .child(muted(format!("{} growth", money(point.total - point.paid))))
        .child(div().flex_1())
        .child(strong(format!("Year {year} · {}", money(point.total))));
    plot(stack().child(summary), data, &state, &s)
}

pub(super) fn forecast(
    view: &View<'_>,
    n: &Part,
    resource: Option<&Resource>,
    width: f32,
    w: &mut Window,
    cx: &mut App,
) -> Div {
    let Some(Resource::Forecast {
        place,
        zone,
        hours,
        fahrenheit,
    }) = resource
    else {
        return view.unavailable(n.get("location"), "Forecast");
    };
    if hours.is_empty() {
        return view.unavailable(place, "Forecast");
    }
    let id = n.id;
    let count = n
        .get("hours")
        .parse::<usize>()
        .unwrap_or(12)
        .clamp(1, 24)
        .min(hours.len());
    let hours = &hours[..count];
    let f = view.s.ui_units.get(&id).copied().unwrap_or(*fahrenheit);
    let temp = |c: f64| if f { c * 1.8 + 32. } else { c };
    let mut metrics: Vec<_> = n
        .children
        .iter()
        .filter_map(|c| match c.tag.as_str() {
            "PrecipitationChart" => Some(true),
            "TemperatureChart" => Some(false),
            _ => None,
        })
        .collect();
    if metrics.is_empty() {
        metrics.extend([false, true]);
    }
    metrics.dedup();
    let rain = view.s.ui_tabs.get(&id).map_or(metrics[0], |i| *i == 1);
    let selected = n.children.iter().find(|c| c.tag == "Highlight");
    let times: Vec<_> = hours
        .iter()
        .map(|h| h.time.split_once('T').map_or(h.time.as_str(), |(_, t)| t))
        .collect();
    let highlighted = selected.and_then(|h| {
        let start = times.iter().position(|t| *t == h.get("from"))?;
        let end = times.iter().rposition(|t| *t == h.get("to"))?;
        (start < end).then_some((start, end))
    });
    let state = w.use_keyed_state("hourly", cx, |_, _| State::default());
    let mut s = state.read(cx).clone();
    let i = s
        .cursor
        .unwrap_or_else(|| highlighted.map_or(0, |(a, b)| (a + b) / 2))
        .min(count - 1);
    s.cursor = Some(i);
    s.highlight = highlighted;
    let h = &hours[i];
    let day = h.time.split_once('T').map_or("", |(date, _)| date);
    let chance = h.rain.map_or(String::new(), |p| format!(" · {p}% rain"));
    let header = stack()
        .relative()
        .gap_0()
        .rounded_xl()
        .overflow_hidden()
        .bg(rgb(hig::SUNKEN))
        .when(width > 400. && width > 25. * f32::from(w.rem_size()), |d| {
            d.text_color(gpui::white()).child(
                div()
                    .absolute()
                    .inset_0()
                    .child(img(SKY.clone()).size_full().object_fit(ObjectFit::Fill)),
            )
        })
        .child(
            stack()
                .relative()
                .gap_0()
                .p_3()
                .child(
                    strong(place.clone())
                        .text_size(rems(1.18))
                        .max_w(relative(0.7)),
                )
                .child(div().text_sm().child(format!("{day} · {}", times[i])))
                .child(strong(format!("{:.0}°", temp(h.celsius))).text_size(rems(2.)))
                .child(div().text_sm().child(format!("{}{chance}", h.condition))),
        );
    let mut bar = row();
    for (index, &wet) in metrics.iter().enumerate().take(2) {
        bar = bar.child(
            chip(
                ("weather", index),
                if wet { "Rain chance" } else { "Temperature" },
                rain == wet,
                view.state,
                move |s| {
                    s.ui_tabs.insert(id, usize::from(wet));
                },
            )
            .debug_selector(move || format!("ui-weather-{id}-{index}")),
        );
    }
    bar = bar.child(div().flex_1());
    for use_f in [true, false] {
        bar = bar.child(
            chip(
                ("units", usize::from(use_f)),
                if use_f { "°F" } else { "°C" },
                f == use_f,
                view.state,
                move |s| {
                    s.ui_units.insert(id, use_f);
                },
            )
            .debug_selector(move || format!("ui-unit-{id}-{use_f}")),
        );
    }
    let data = json!({
        "type": if rain {"bar"}else{"line"},
        "categories":times,
        "y":{"unit": if rain {"%"}else if f {"°F"}else{"°C"}},
        "series":[{"name":if rain {"Rain chance"}else{"Temperature"},
            "values":hours.iter().map(|h|if rain {h.rain.map(f64::from)}else{Some(temp(h.celsius).round())}).collect::<Vec<_>>()}]
    });
    let base = stack()
        .child(header)
        .child(bar)
        .debug_selector(move || format!("ui-forecast-{id}-{rain}-{f}"));
    plot(base, data, &state, &s)
        .children(highlighted.map(|(a, b)| {
            strong(format!("{} – {} · highlighted", times[a], times[b])).text_color(rgb(hig::GREEN))
        }))
        .child(
            row()
                .child(muted(format!("Local time · {}", zone.replace('_', " "))))
                .child(
                    Button::new("weather-source")
                        .ghost()
                        .small()
                        .label("Open-Meteo ↗")
                        .on_click(|_, _, cx| cx.open_url("https://open-meteo.com/")),
                ),
        )
}
