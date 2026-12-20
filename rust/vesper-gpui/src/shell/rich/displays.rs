use super::*;
use crate::shell::style as hig;
use controls::{State, chip};
const PAGE: usize = 15;
fn bar(fraction: f64, color: u32) -> Div {
    div().h(px(6.)).rounded_full().bg(rgb(BORDER)).child(
        div()
            .h_full()
            .rounded_full()
            .w(relative(fraction.clamp(0., 1.) as f32))
            .bg(rgb(color)),
    )
}

pub(in crate::shell) mod code;
mod diff;
mod key_values;
mod table_card;
mod trees;

pub(super) use code::code_group;
pub(super) use diff::diff;
pub(super) use key_values::kv;
pub(super) use table_card::data_table;
pub(super) use trees::{file_tree, http, json_tree};

fn card_row() -> Div {
    div().w_full().min_w_0().flex().items_center().gap(px(9.))
}

fn card_header(title: &str, subtitle: Option<String>) -> Div {
    card_row().flex_wrap().gap(px(11.)).child(
        div()
            .flex_1()
            .min_w(px(140.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(19.))
                    .line_height(px(24.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_owned()),
            )
            .children(subtitle.map(muted)),
    )
}

fn card_footer() -> Div {
    card_row()
        .flex_wrap()
        .gap(px(10.))
        .border_t_1()
        .border_color(frame::ink(BORDER))
        .pt(px(9.))
}

fn inset_panel() -> Div {
    div()
        .w_full()
        .min_w_0()
        .rounded(px(11.))
        .border_1()
        .border_color(frame::ink(BORDER))
        .bg(frame::ink(hig::SUNKEN))
        .overflow_hidden()
}

fn segment_bar() -> Div {
    div()
        .flex()
        .items_center()
        .flex_wrap()
        .gap(px(2.))
        .p(px(3.))
        .rounded(px(10.))
        .border_1()
        .border_color(frame::ink(BORDER))
        .bg(frame::ink(hig::SUNKEN))
}

fn segment(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    state: &Entity<State>,
    action: impl Fn(&mut State) + 'static,
) -> Button {
    chip(id, label, false, state, action)
        .ghost()
        .rounded(px(6.))
        .text_size(px(12.))
        .text_color(frame::ink(if selected { TEXT } else { MUTED }))
        .when(selected, |b| b.bg(frame::ink(hig::RAISED)))
        .toggled(selected)
}

fn pill(label: impl Into<SharedString>, tone: u32) -> Div {
    div()
        .flex_none()
        .rounded(px(6.))
        .px(px(7.))
        .py(px(3.))
        .text_size(px(11.))
        .line_height(px(15.))
        .font_weight(FontWeight::SEMIBOLD)
        .bg(frame::ink(tone).opacity(0.12))
        .text_color(frame::ink(tone))
        .child(label.into())
}

fn mono() -> Div {
    div()
        .font_family("Menlo")
        .text_size(px(12.))
        .line_height(px(20.))
}

fn code_panel() -> Div {
    inset_panel()
        .font_family("Menlo")
        .text_size(px(12.))
        .line_height(px(22.))
        .py(px(12.))
}

fn status_tone(value: &str) -> u32 {
    match value.trim().to_ascii_lowercase().as_str() {
        "success" | "ready" | "published" | "complete" | "completed" | "ok" | "passed"
        | "healthy" | "active" | "done" => hig::GREEN,
        "warning" | "warn" | "review" | "pending" | "degraded" | "waiting" => hig::ORANGE,
        "danger" | "error" | "failed" | "blocked" | "critical" => hig::RED,
        "info" | "running" | "in progress" | "blue" => hig::BLUE,
        "positive" | "green" | "mint" => hig::GREEN,
        "caution" | "orange" | "yellow" | "gold" => hig::ORANGE,
        "negative" | "red" => hig::RED,
        "violet" | "purple" => hig::VIOLET,
        _ => MUTED,
    }
}

pub(super) struct Table {
    title: Option<String>,
    subtitle: Option<String>,
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
    numbers: Vec<Vec<Option<f64>>>,
}

impl Table {
    #[cfg(test)]
    fn new(
        title: Option<String>,
        subtitle: Option<String>,
        headers: &[&str],
        rows: Vec<Vec<String>>,
    ) -> Self {
        Self {
            title,
            subtitle,
            headers: headers.iter().map(|h| h.to_string()).collect(),
            rows,
            numbers: vec![],
        }
    }

    pub(super) fn linked(headers: Vec<String>, cells: Vec<Vec<(String, Option<f64>)>>) -> Self {
        let (rows, numbers) = cells.into_iter().map(|r| r.into_iter().unzip()).unzip();
        Self {
            title: None,
            subtitle: None,
            headers,
            rows,
            numbers,
        }
    }

    fn order(&self, sort: Option<(usize, bool)>) -> Vec<usize> {
        let mut ids: Vec<_> = (0..self.rows.len()).collect();
        if let Some((col, desc)) = sort {
            let text = |i: usize| {
                self.rows[i]
                    .get(col)
                    .map(String::as_str)
                    .unwrap_or_default()
            };
            let number = |i: usize| {
                self.numbers
                    .get(i)
                    .and_then(|r| r.get(col))
                    .copied()
                    .flatten()
                    .or_else(|| text(i).parse::<f64>().ok())
            };
            ids.sort_by(|&a, &b| {
                let order = match (number(a), number(b)) {
                    (Some(a), Some(b)) => a.total_cmp(&b),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    _ => text(a).cmp(text(b)),
                };
                if desc { order.reverse() } else { order }
            });
        }
        ids
    }

    pub(super) fn csv(&self, order: &[usize]) -> String {
        let row = |cells: &Vec<String>| {
            cells
                .iter()
                .map(|s| format!("\"{}\"", s.replace('"', "\"\"")))
                .collect::<Vec<_>>()
                .join(",")
        };
        std::iter::once(row(&self.headers))
            .chain(order.iter().map(|i| row(&self.rows[*i])))
            .collect::<Vec<_>>()
            .join("\r\n")
    }
}

// Leave CSV and sorting values intact. Only shorten machine precision noise
// when the rounded value is within two floating point steps of the original.
pub(super) fn display_cell(raw: &str, numeric: bool) -> String {
    if numeric
        && raw.len() >= 16
        && raw.contains('.')
        && let Ok(n) = raw.parse::<f64>()
        && n.is_finite()
    {
        let rounded = format!("{n:.12}");
        if let Ok(r) = rounded.parse::<f64>()
            && n.to_bits().abs_diff(r.to_bits()) <= 2
        {
            return rounded
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_string();
        }
    }
    if raw.len() >= 20
        && raw.as_bytes().get(10) == Some(&b'T')
        && let Ok(at) = raw.parse::<jiff::Timestamp>()
    {
        return at
            .to_zoned(jiff::tz::TimeZone::system())
            .strftime("%b %d, %Y · %H:%M")
            .to_string();
    }
    raw.to_owned()
}

#[cfg(test)]
#[test]
fn machine_precision_is_not_display_precision() {
    assert_eq!(display_cell("1.2000000000000002", true), "1.2");
    assert_eq!(
        display_cell("0.0000000000000002", true),
        "0.0000000000000002"
    );
    assert_eq!(
        display_cell("1.2000000000000002", false),
        "1.2000000000000002"
    );
}

pub(super) fn cell(
    value: &data::RbDataTableCellValue,
    col: &data::RbDataTableColumn,
) -> (String, Option<f64>) {
    use data::{RbDataTableCellValue as V, RbDataTableColumnType as T};
    let n = match value {
        V::Number { value } => *value,
        V::Text { value } if !value.is_empty() => return (value.clone(), None),
        V::Bool { value } => return ((if *value { "Yes" } else { "No" }).into(), None),
        _ => return ("—".into(), None),
    };
    let text = match col.column_type {
        T::Currency => format!(
            "{}{}{:.2}",
            if n < 0. { "-" } else { "" },
            col.currency_symbol,
            n.abs()
        ),
        T::Percent => format!(
            "{}%",
            charts::rb_compact_number(if n.abs() < 1. { n * 100. } else { n })
        ),
        T::Duration if n.abs() >= 60000. => format!("{:.1}m", n / 60000.),
        T::Duration if n.abs() >= 1000. => format!("{:.2}s", n / 1000.),
        T::Duration => format!("{}ms", n.round()),
        _ => charts::rb_compact_number(n),
    };
    (text, Some(n))
}

fn datatable(v: &data::RbDataTableSpec) -> Table {
    let (rows, numbers) = v
        .rows
        .iter()
        .map(|r| {
            v.columns
                .iter()
                .map(|c| {
                    r.cells
                        .iter()
                        .find(|x| x.key == c.key)
                        .map_or_else(|| ("—".into(), None), |x| cell(&x.value, c))
                })
                .unzip::<_, _, Vec<_>, Vec<_>>()
        })
        .unzip();
    Table {
        title: v.title.clone(),
        subtitle: v.subtitle.clone(),
        headers: v.columns.iter().map(|c| c.label.clone()).collect(),
        rows,
        numbers,
    }
}

pub(super) fn table(base: Div, t: &Table, state: &Entity<State>, s: &State) -> Div {
    let order = t.order(s.sort);
    let start = (s.page * PAGE).min(order.len().saturating_sub(1));
    let end = (start + PAGE).min(order.len());
    let width = px(if t.headers.len() <= 2 { 210. } else { 145. });
    let column = || div().w(width).flex_shrink_0().px_1().py_1();
    let headers = div()
        .flex()
        .children(t.headers.iter().enumerate().map(|(i, h)| {
            let suffix = match s.sort {
                Some((col, true)) if col == i => " ↓",
                Some((col, false)) if col == i => " ↑",
                _ => "",
            };
            column().child(chip(
                ("column", i),
                format!("{h}{suffix}"),
                !suffix.is_empty(),
                state,
                move |s| {
                    s.sort = Some((i, s.sort == Some((i, false))));
                    s.page = 0;
                },
            ))
        }));
    base.children(t.title.clone())
        .children(t.subtitle.clone().map(muted))
        .child(style::contain_scroll(
            "scroll-table-rows",
            div()
                .id("rows")
                .overflow_x_scroll()
                .child(headers)
                .children(order[start..end].iter().map(|&i| {
                    div()
                        .flex()
                        .children(t.rows[i].iter().enumerate().map(|(j, v)| {
                            let numeric = t
                                .numbers
                                .get(i)
                                .and_then(|r| r.get(j))
                                .is_some_and(Option::is_some);
                            column()
                                .when(numeric, |col| col.text_right())
                                .border_t_1()
                                .border_color(rgb(BORDER))
                                .child(display_cell(v, numeric))
                        }))
                })),
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(muted(format!("{} rows", order.len())).flex_1())
                .when(start > 0, |r| {
                    r.child(chip("back", "Previous", false, state, |s| {
                        s.page = s.page.saturating_sub(1)
                    }))
                })
                .when(order.len() > PAGE, |r| {
                    r.child(muted(format!("{}–{end}", start + 1)))
                })
                .when(end < order.len(), |r| {
                    r.child(chip("more", "Next", false, state, |s| s.page += 1))
                })
                .child(copy("csv", "Copy CSV", t.csv(&order)).label("CSV")),
        )
}

fn trend(index: usize, name: String, points: Vec<(String, f64)>, compact: bool) -> Div {
    let line = gpui_component::chart::LineChart::new(points)
        .id(("trend", index))
        .name(name.clone())
        .accessibility_label(name)
        .x(|p: &(String, f64)| p.0.clone())
        .y(|p| p.1)
        .linear()
        .interactive(true)
        .appear(false)
        .dot()
        .stroke(rgb([hig::BLUE, hig::GREEN, hig::VIOLET][index % 3]))
        .x_axis(!compact)
        .y_axis(!compact)
        .x_tick_count(4)
        .grid(!compact);
    div()
        .w_full()
        .h(px(if compact { 76. } else { 170. }))
        .child(line)
}

pub(in crate::shell) fn sparkline(index: usize, name: String, values: &[f64]) -> Div {
    let points = values
        .iter()
        .enumerate()
        .map(|(i, n)| ((i + 1).to_string(), *n))
        .collect();
    trend(index, name, points, true)
}

// Build exports only on demand. Native sparkline and Sankey widgets have no SVG
// backing, so draw the trend or weighted links from their original data.
pub(super) fn chart_export(
    v: &charts::RbChartSpec,
    diagram: Option<&visual::Diagram>,
    graphic: bool,
) -> String {
    use std::fmt::Write;
    let data = v.table_rows();
    if !graphic {
        let order = (0..data.rows.len()).collect::<Vec<_>>();
        return Table {
            title: None,
            subtitle: None,
            headers: data.headers,
            rows: data.rows,
            numbers: vec![],
        }
        .csv(&order);
    }
    let escape = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let mut figure = String::new();
    let mut y = 48usize;
    if let Some(g) = diagram {
        let svg = g.labeled_svg(None);
        let h = svg
            .split("viewBox='0 0 640 ")
            .nth(1)
            .and_then(|s| s.split_once('\''))
            .and_then(|(h, _)| h.parse::<usize>().ok())
            .unwrap_or(240);
        let _ = write!(
            figure,
            "<g transform='translate(10 {y}) scale(.5)'>{svg}</g>"
        );
        y += h;
    } else if let Some(flow) = &v.sankey {
        let peak = flow.links.iter().map(|l| l.value).fold(1., f64::max);
        for (link, row) in flow.links.iter().zip(&data.rows) {
            let thickness = 1. + 14. * link.value / peak;
            let _ = write!(
                figure,
                "<text x='10' y='{y}'>{}</text><path d='M210 {} h220' stroke='#8165da' stroke-width='{thickness}'/><text x='448' y='{y}'>{}</text>",
                escape(&row[0]),
                y - 4,
                escape(&row[1])
            );
            y += 24;
        }
    } else {
        let values = &v.sparkline_values;
        let min = values.iter().copied().fold(f64::INFINITY, f64::min);
        let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        figure.push_str("<polyline fill='none' stroke='#8165da' stroke-width='3' points='");
        for (i, value) in values.iter().enumerate() {
            let _ = write!(
                figure,
                "{},{} ",
                10 + i * 620 / (values.len() - 1).max(1),
                y as f64 + 142. - 140. * (value - min) / (max - min).max(f64::EPSILON)
            );
        }
        figure.push_str("'/>");
        y += 162;
    }
    let mut width = 660;
    for row in std::iter::once(&data.headers).chain(&data.rows) {
        y += 20;
        let line = row.join("   ·   ");
        width = width.max(24 + line.chars().count() * 13);
        let _ = write!(figure, "<text x='10' y='{y}'>{}</text>", escape(&line));
    }
    let title = escape(v.title.as_deref().unwrap_or("Chart"));
    let height = y + 20;
    format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{width}' height='{height}' viewBox='0 0 {width} {height}' font-family='sans-serif' font-size='13' fill='#{:06x}'><rect width='100%' height='100%' fill='#{:06x}'/><text x='10' y='23' font-size='17'>{title}</text>{figure}</svg>",
        crate::shell::palette::raw(TEXT),
        crate::shell::palette::raw(SURFACE)
    )
}

fn spark_value(v: &charts::RbChartSpec, i: usize) -> String {
    let value = charts::rb_chart_format_value(v.sparkline_values[i], v.y.unit.clone());
    format!("Point {} · {value}", i + 1)
}

#[cfg(test)]
#[test]
fn sparkline_keeps_units_at_every_point() {
    let v =
        charts::parse_rb_chart(r#"{"type":"sparkline","values":[3,4,5],"y":{"unit":"ms"}}"#.into())
            .unwrap();
    assert_eq!(spark_value(&v, 2), "Point 3 · 5 ms");
    assert_eq!(spark_value(&v, 1), "Point 2 · 4 ms");
    assert_eq!(spark_value(&v, 0), "Point 1 · 3 ms");
}

pub(super) fn chart(
    base: Div,
    v: &charts::RbChartSpec,
    diagram: Option<&visual::Diagram>,
    state: &Entity<State>,
    s: &State,
) -> Div {
    let spark = v.chart_type == charts::RbChartType::Sparkline && v.sparkline_values.len() > 1;
    let show = spark || diagram.is_some() || v.sankey.is_some();
    let base = base.children(v.subtitle.clone().map(muted));
    if !show || s.expanded == Some(true) {
        let data = v.table_rows();
        return table(
            base,
            &Table {
                title: None,
                subtitle: None,
                headers: data.headers,
                rows: data.rows,
                numbers: vec![],
            },
            state,
            s,
        );
    }
    if spark {
        let values = &v.sparkline_values;
        let n = values.len();
        let i = s.cursor.unwrap_or(n - 1).min(n - 1);
        return base
            .child(trend(
                0,
                v.title.clone().unwrap_or_else(|| "Trend".into()),
                values
                    .iter()
                    .enumerate()
                    .map(|(i, v)| ((i + 1).to_string(), *v))
                    .collect(),
                !s.large,
            ))
            .child(
                special::row()
                    .child(
                        chip("previous-point", "Previous", false, state, move |s| {
                            s.cursor = Some(i.saturating_sub(1))
                        })
                        .disabled(i == 0),
                    )
                    .child(spark_value(v, i))
                    .child(
                        chip("next-point", "Next", false, state, move |s| {
                            s.cursor = Some((i + 1).min(n - 1))
                        })
                        .disabled(i + 1 == n),
                    ),
            )
            .children(v.sparkline_delta.clone());
    }
    if let Some(data) = &v.sankey {
        use gpui_component::{chart::SankeyChart, plot::shape::SankeyLink};
        let index = |id: &str| data.nodes.iter().position(|n| n.id == id);
        let links = data
            .links
            .iter()
            .filter_map(|l| Some(SankeyLink::new(index(&l.from)?, index(&l.to)?, l.value)));
        let nodes = data
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (i, n.label.clone()));
        let unit = v.y.unit.clone();
        let selected = s.isolate;
        let connected: Vec<_> = data
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| {
                selected.is_none_or(|active| {
                    i == active
                        || data.links.iter().any(|l| {
                            (l.from == n.id && index(&l.to) == Some(active))
                                || (l.to == n.id && index(&l.from) == Some(active))
                        })
                })
            })
            .collect();
        let chart = SankeyChart::new(nodes, links)
            .id("flow")
            .accessibility_label(v.title.clone().unwrap_or_else(|| "Flow diagram".into()))
            .node_label(|(_, name)| name.clone().into())
            .node_color(move |(i, _)| {
                rgb(if connected[*i] {
                    visual::color(*i)
                } else {
                    BORDER
                })
            })
            .value_label(move |_, value| charts::rb_chart_format_value(value, unit.clone()).into())
            .node_width(13.)
            .interactive(true)
            .appear(false);
        let mut base = base.child(
            div()
                .w_full()
                .h(px(if s.large { 400. } else { 230. }))
                .child(chart),
        );
        let mut keys = special::row();
        for (i, node) in data.nodes.iter().enumerate() {
            let active = selected == Some(i);
            if active {
                let incoming: f64 = data
                    .links
                    .iter()
                    .filter(|l| l.to == node.id)
                    .map(|l| l.value)
                    .sum();
                let outgoing: f64 = data
                    .links
                    .iter()
                    .filter(|l| l.from == node.id)
                    .map(|l| l.value)
                    .sum();
                base = base.child(special::strong(format!(
                    "{}  ·  In {}  ·  Out {}",
                    node.label,
                    v.formatted_value(incoming),
                    v.formatted_value(outgoing)
                )));
            }
            keys = keys.child(
                chip(
                    ("flow-node", i),
                    node.label.clone(),
                    active,
                    state,
                    move |s| s.isolate = (s.isolate != Some(i)).then_some(i),
                )
                .max_w(px(180.))
                .tooltip(node.label.clone()),
            );
        }
        return base.child(keys);
    }
    if let Some(graph) = diagram {
        if let Some(domain) = &graph.axis {
            return inspection::render(base, v, graph, domain, state, s);
        }
        if !graph.marks.empty() {
            return graph.legend(marks::inspect(base, graph, state, s));
        }
        return graph.render(base);
    }
    base
}

fn stat_columns(width: f32, scale: f32) -> usize {
    (width / (185. * scale)).floor().clamp(1., 4.) as usize
}

pub(super) fn stats(
    base: Div,
    v: &charts::RbStatsSpec,
    width: f32,
    scale: f32,
    opacity: &[f32],
) -> Div {
    let columns = stat_columns(width, scale);
    special::title(base, &v.title)
        .children(v.subtitle.clone().map(muted))
        .children(v.items.chunks(columns).enumerate().map(|(index, row)| {
            div()
                .flex()
                .w_full()
                .gap_y_2()
                .children(row.iter().enumerate().map(|(n, i)| {
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .flex_1()
                        .gap_1()
                        .when(n > 0, |d| d.pl_4().border_l_1().border_color(rgb(BORDER)))
                        .when(n + 1 < row.len(), |d| d.pr_3())
                        .opacity(opacity.get(index * columns + n).copied().unwrap_or(1.))
                        .debug_selector(|| format!("stat-{}", i.id))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap_x_2()
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(rems(1.3125))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(i.value.clone()),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_color(rgb(MUTED))
                                        .text_sm()
                                        .child(i.label.clone()),
                                ),
                        )
                        .when((2..=500).contains(&i.sparkline.len()), |b| {
                            b.child(sparkline(i.id as usize, i.label.clone(), &i.sparkline))
                        })
                        .children(i.delta.clone().map(|d| {
                            div()
                                .text_color(rgb(match i.tone.as_deref() {
                                    Some("positive") => hig::GREEN,
                                    Some("negative") => hig::RED,
                                    _ => MUTED,
                                }))
                                .child(d)
                        }))
                        .children(i.subtitle.clone().map(muted))
                }))
        }))
}

#[cfg(test)]
#[test]
fn stats_wrap_by_available_reading_width() {
    assert_eq!(stat_columns(680., 1.), 3);
    assert_eq!(stat_columns(320., 1.), 1);
    assert_eq!(stat_columns(680., 1.75), 2);
    assert_eq!(stat_columns(0., 1.), 1);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formatted_cells_keep_numeric_order_and_pad_short_rows() {
        let spec = data::parse_rb_data_table(
            r#"{"columns":[{"key":"cost","type":"currency","currency":"€"},{"key":"ms","type":"duration"}],"rows":[[12,1500],[2],[-5,60000]]}"#.into(),
        ).unwrap();
        let t = datatable(&spec);
        assert_eq!(t.rows[1], ["€2.00", "—"]);
        assert_eq!(t.rows[2], ["-€5.00", "1.0m"]);
        assert_eq!(t.order(Some((0, false))), [2, 1, 0]);
        assert_eq!(t.order(Some((0, true))), [0, 1, 2]);
    }

    #[test]
    fn csv_quotes_and_uses_display_order() {
        let t = Table::new(
            None,
            None,
            &["Name"],
            vec![vec!["a, b".into()], vec!["\"c\"".into()]],
        );
        assert_eq!(t.csv(&[1, 0]), "\"Name\"\r\n\"\"\"c\"\"\"\r\n\"a, b\"");
    }
}
