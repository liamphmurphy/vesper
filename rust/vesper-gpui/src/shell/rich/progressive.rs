//! In-progress data is for reading. Only complete, validated records leave
//! the parser, and submission, copying, export and source wait for the fence.
use super::*;

enum Preview {
    Forecast(Box<everyday::Forecast>),
    Scoreboard(charts::everyday::Scoreboard),
    Gallery(cards::RbGallerySpec),
    Stats(charts::RbStatsSpec),
    Timeline(comparisons::RbTimelineSpec),
    Table(data::RbDataTableSpec),
    Chart(Box<charts::RbChartSpec>, Box<visual::Diagram>),
}

impl Preview {
    fn parse(kind: &str, prefix: &str, end: &str) -> Option<Self> {
        let source = format!("{prefix}{end}");
        Some(match kind {
            "forecast" => Self::Forecast(Box::new(everyday::Forecast::new(
                charts::everyday::forecast(&source).ok()?,
            ))),
            "scoreboard" => Self::Scoreboard(charts::everyday::scoreboard(&source).ok()?),
            "gallery" => Self::Gallery(cards::parse_rb_gallery(source)?),
            "stats" => Self::Stats(charts::parse_rb_stats(source).ok()?),
            "timeline" => Self::Timeline(comparisons::parse_rb_timeline(source).ok()?),
            "datatable" => Self::Table(data::parse_rb_data_table(source).ok()?),
            "chart" => {
                let chart = charts::parse_rb_chart(source).ok()?;
                // The inspection legend reports a total for stacked series.
                // Wait for the array to close before calculating that total.
                if end == "]}"
                    && matches!(
                        chart.chart_type,
                        charts::RbChartType::StackedArea | charts::RbChartType::StackedBar
                    )
                {
                    return None;
                }
                let diagram = visual::chart(&chart)?;
                Self::Chart(Box::new(chart), Box::new(diagram))
            }
            _ => return None,
        })
    }
}

// Compare the completed prefix, including its contents, so replacing a stream
// with another of the same length never borrows stale data. Cache failures too.
#[derive(Default)]
struct Cache {
    kind: String,
    prefix: String,
    end: &'static str,
    parsed: Option<Preview>,
}

impl Cache {
    fn update(&mut self, kind: &str, prefix: &str, end: &'static str) {
        if self.kind == kind && self.prefix == prefix && self.end == end {
            return;
        }
        self.kind = kind.to_owned();
        self.prefix = prefix.to_owned();
        self.end = end;
        self.parsed = Preview::parse(kind, prefix, end);
    }
}

#[derive(Default)]
pub(super) struct RecordFades {
    offset: usize,
    starts: Vec<Instant>,
}

impl RecordFades {
    fn opacity(&mut self, offset: usize, count: usize, w: &Window) -> Vec<f32> {
        if self.offset != offset {
            self.starts.clear();
            self.offset = offset;
        }
        let now = Instant::now();
        self.starts.resize(count, now);
        let mut active = false;
        let values = self
            .starts
            .iter()
            .map(|start| {
                let t = (now.duration_since(*start).as_secs_f32() / FADE.as_secs_f32()).min(1.);
                active |= t < 1.;
                1. - (1. - t).powi(3)
            })
            .collect();
        if active {
            w.request_animation_frame();
        }
        values
    }
}

pub(super) fn preview(
    block: &streaming::RbStreamingPendingRichBlock,
    offset: usize,
    cards: Option<&Entity<CardStates>>,
    live: Option<&Reply>,
    animate: bool,
    window: &mut Window,
    cx: &mut App,
) -> Option<Div> {
    let kind = streaming::rb_streaming_canonical_kind(block.kind.clone());
    if kind == "ui" {
        let target = Some(card::Target::Streaming(
            cards.cloned(),
            offset,
            live.cloned(),
        ));
        return card::partial_ui(&block.raw_body, target)
            .map(|v| div().debug_selector(|| "pending-visual".into()).child(v));
    }
    if !matches!(
        kind.as_str(),
        "forecast" | "scoreboard" | "gallery" | "stats" | "timeline" | "datatable" | "chart"
    ) {
        return None;
    }
    let (prefix, end) = streaming::preview_source(&block.raw_body)
        .or_else(|| {
            if kind == "datatable" {
                return streaming::preview_csv_source(&block.raw_body).map(|s| (s, ""));
            }
            None
        })
        .unwrap_or_default();
    let cache = window.use_keyed_state("pending-data", cx, |_, _| Cache::default());
    cache.update(cx, |last, _| last.update(&kind, prefix, end));
    let controls = window.use_keyed_state("pending-inspect", cx, |_, _| controls::State::default());
    let (width, measure) = frame::measure(window, cx);
    let base = frame::surface(frame::presentation(&kind)?)
        .debug_selector(|| "pending-visual".into())
        .child(measure)
        .min_h(px(match kind.as_str() {
            "chart" => 307.,
            "gallery" => 96.,
            "stats" => 62.,
            _ => streaming::rb_streaming_preferred_placeholder_height(kind.clone()) as f32,
        }));
    let opacity = |n| {
        cards
            .filter(|_| animate)
            .map(|c| c.read(cx).records.borrow_mut().opacity(offset, n, window))
            .unwrap_or_default()
    };
    let content = match cache.read(cx).parsed.as_ref() {
        Some(Preview::Forecast(data)) => data.render(base, &controls, controls.read(cx), None),
        Some(Preview::Scoreboard(data)) => everyday::scoreboard(base, data),
        Some(Preview::Gallery(album)) => {
            let count = album.items.len().min(3);
            let tile = |index: usize| {
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .debug_selector(|| format!("pending-photo-{index}"))
                    .bg(rgb(hig::RAISED))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(hig::icon(gpui_kit_assets::IconName::Image, MUTED, 20.))
            };
            let mosaic = div()
                .flex()
                .gap(px(2.))
                .rounded(px(16.))
                .overflow_hidden()
                .w_full()
                .aspect_ratio(680. / 338.)
                .max_h(px(400.))
                .child(tile(0));
            base.child(match count {
                1 => mosaic,
                2 => mosaic.child(tile(1)),
                _ => mosaic.child(
                    div()
                        .w(relative(0.4))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(tile(1))
                        .child(tile(2)),
                ),
            })
            .children(album.title.clone())
        }
        Some(Preview::Stats(stats)) => displays::stats(
            base,
            stats,
            width,
            f32::from(window.rem_size()) / 16.,
            &opacity(stats.items.len()),
        ),
        Some(Preview::Timeline(timeline)) => {
            visual::timeline(base, timeline, &controls, controls.read(cx))
        }
        Some(Preview::Table(data)) => rows(base, data, &opacity(data.rows.len().min(5))),
        Some(Preview::Chart(chart, graph)) => base.child(displays::chart(
            special::title(
                special::stack().debug_selector(|| "pending-chart".into()),
                &chart.title,
            ),
            chart,
            Some(graph),
            &controls,
            controls.read(cx),
        )),
        None => special::title(base, &block.title),
    };
    Some(content.child(muted(streaming::rb_streaming_placeholder_label(kind))))
}

fn rows(base: Div, data: &data::RbDataTableSpec, opacity: &[f32]) -> Div {
    let cell = |text: String| {
        div()
            .min_w_0()
            .flex_1()
            .px_2()
            .py_1()
            .truncate()
            .child(text)
    };
    let row = || {
        div()
            .flex()
            .w_full()
            .text_sm()
            .border_b_1()
            .border_color(rgb(BORDER))
    };
    let header = row()
        .font_weight(FontWeight::SEMIBOLD)
        .children(data.columns.iter().map(|col| cell(col.label.clone())));
    let samples = data.rows.iter().take(5).enumerate().map(|(i, item)| {
        row()
            .opacity(opacity.get(i).copied().unwrap_or(1.))
            .debug_selector(|| format!("pending-row-{i}"))
            .children(data.columns.iter().map(|column| {
                let (value, number) = item
                    .cells
                    .iter()
                    .find(|entry| entry.key == column.key)
                    .map(|entry| displays::cell(&entry.value, column))
                    .unwrap_or_else(|| ("—".to_owned(), None));
                cell(displays::display_cell(&value, number.is_some()))
            }))
    });
    special::title(base, &data.title)
        .children(data.subtitle.clone().map(muted))
        .child(style::contain_scroll(
            "pending-columns",
            div().id("pending-table").overflow_x_scroll().child(
                div()
                    .min_w(rems(data.columns.len() as f32 * 6.))
                    .child(header)
                    .children(samples),
            ),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_for_the_last_series_before_displaying_totals() {
        let prefix = r#"{"type":"stacked-bar","categories":["A","B"],"series":[{"name":"First","values":[1,2]}"#;
        assert!(Preview::parse("chart", prefix, "]}").is_none());
        assert!(Preview::parse("chart", &format!("{prefix}]"), "}").is_some());
    }

    #[test]
    fn replace_equal_length_data_and_drop_invalid_revisions() {
        let mut cache = Cache::default();
        for value in [1, 2] {
            let prefix = format!(r#"[{{"label":"Seconds","value":{value}}}"#);
            cache.update("stats", &prefix, "]");
            let Some(Preview::Stats(stats)) = &cache.parsed else {
                panic!()
            };
            assert_eq!(stats.items[0].value, value.to_string());
        }
        cache.update("stats", "[{}", "]");
        assert!(cache.parsed.is_none());
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn entries_appear_before_closing_the_fence(cx: &mut TestAppContext) {
        struct Fixture;
        impl Render for Fixture {
            fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let cases = [
                    (
                        "forecast",
                        r#"{"title":"Hill","date":"Tue","unit":"C","hours":[{"time":"1","temperature":4,"precipitation":20},{"time":"2","temperature":6,"precipitation":30},{"time":"3""#,
                    ),
                    (
                        "scoreboard",
                        r#"{"title":"Cup","date":"Tue","games":[{"home":"A","away":"B","status":"Final","scores":[2,1]},{"home":"C""#,
                    ),
                    (
                        "stats",
                        r#"[{"label":"Complete","value":3},{"label":"Pending","value":7"#,
                    ),
                    (
                        "timeline",
                        r#"{"events":[{"label":"First","at":2},{"label":"Next""#,
                    ),
                    ("data-table", r#"{"columns":["Label"],"rows":[["A"],["B""#),
                    (
                        "chart",
                        r#"{"type":"bar","categories":["A","B"],"series":[{"name":"Test","values":[1,2]},"#,
                    ),
                ];
                let mut body = div().size_full().flex().flex_col();
                for (kind, data) in cases {
                    let display =
                        streaming::rb_streaming_prepare_for_display(format!("~~~{kind}\n{data}"));
                    let block = display.pending_rich_block.unwrap();
                    let view = w.with_id(kind, |w| {
                        preview(&block, 0, None, None, false, w, cx).unwrap()
                    });
                    body = body.child(div().id(kind).child(view));
                }
                body
            }
        }
        cx.update(gpui_component::init);
        let handle = cx.open_window(size(px(360.), px(2050.)), |w, cx| {
            let fixture = cx.new(|_| Fixture);
            gpui_component::Root::new(fixture, w, cx)
        });
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        for key in [
            "forecast-0",
            "game-0",
            "stat-0",
            "milestone-0",
            "pending-row-0",
            "pending-chart",
        ] {
            assert!(ui.debug_bounds(key).is_some(), "{key}");
        }
        for key in [
            "game-1",
            "stat-1",
            "milestone-1",
            "pending-row-1",
            "rich-tools",
        ] {
            assert!(ui.debug_bounds(key).is_none(), "{key}");
        }
    }
}
