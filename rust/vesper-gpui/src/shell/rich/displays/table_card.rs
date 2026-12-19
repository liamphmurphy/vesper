use super::*;
use crate::shell::rich::frame::ink as rgb;
use data::{RbDataTableColumn as Column, RbDataTableColumnType as Kind, RbDataTableSpec};
use std::collections::BTreeSet;

pub(in crate::shell::rich) fn data_table(
    base: Div,
    v: &RbDataTableSpec,
    state: &Entity<State>,
    s: &State,
) -> Div {
    let table = datatable(v);
    let status_column = v
        .columns
        .iter()
        .position(|c| c.column_type == Kind::Status)
        .or_else(|| v.columns.iter().position(is_status));
    let statuses = status_column
        .map(|i| status_values(&table, i))
        .unwrap_or_default();
    let selected = s.isolate.and_then(|i| statuses.get(i)).zip(status_column);
    let peaks: Vec<_> = v
        .columns
        .iter()
        .enumerate()
        .map(|(col, spec)| {
            if spec.column_type == Kind::Currency || is_status(spec) {
                return 0.;
            }
            table
                .numbers
                .iter()
                .filter_map(|r| r[col])
                .fold(0., f64::max)
        })
        .collect();
    let default_sort = status_column.and_then(|_| {
        let mut numeric = peaks.iter().enumerate().filter(|(_, max)| **max > 0.);
        let (col, _) = numeric.next()?;
        numeric.next().is_none().then_some((col, false))
    });
    let sort = s.sort.or(default_sort);
    let order = filtered_order(
        &table,
        sort,
        selected.map(|(status, col)| (status.as_str(), col)),
    );
    let n = order.len();
    let start = s
        .page
        .saturating_mul(PAGE)
        .min(n.saturating_sub(1) / PAGE * PAGE);
    let end = (start + PAGE).min(n);
    let summary = if selected.is_some() {
        format!("{n} of {} rows", table.rows.len())
    } else {
        format!("{n} {}", if n == 1 { "row" } else { "rows" })
    };
    let subtitle = table
        .subtitle
        .as_ref()
        .map_or_else(|| summary.clone(), |text| format!("{text} · {summary}"));
    let header = card_header(
        table.title.as_deref().unwrap_or("Data table"),
        Some(subtitle),
    )
    .when(!statuses.is_empty(), |header| {
        header.child(style::contain_scroll(
            "scroll-status-filters",
            div()
                .id("status-filters")
                .max_w_full()
                .max_h(px(105.))
                .overflow_y_scroll()
                .child(
                    segment_bar()
                        .child(segment(
                            "status-all",
                            "All",
                            selected.is_none(),
                            state,
                            |s| {
                                s.isolate = None;
                                s.page = 0;
                            },
                        ))
                        .children(statuses.iter().enumerate().map(|(i, label)| {
                            segment(
                                ("status-option", i),
                                label.clone(),
                                s.isolate == Some(i),
                                state,
                                move |s| {
                                    s.isolate = Some(i);
                                    s.page = 0;
                                },
                            )
                        })),
                ),
        ))
    });
    let column = |i: usize| {
        div()
            .flex_1()
            .min_w(px(if i == 0 { 120. } else { 83. }))
            .px(px(9.))
            .py(px(10.))
    };
    let row = || div().flex().border_color(rgb(BORDER));
    let column_headers = row()
        .border_b_1()
        .children(table.headers.iter().enumerate().map(|(i, label)| {
            let suffix = match sort {
                Some((col, true)) if col == i => " ↓",
                Some((col, false)) if col == i => " ↑",
                _ => "",
            };
            column(i).py(px(4.)).child(
                chip(
                    ("sort-column", i),
                    format!("{label}{suffix}"),
                    false,
                    state,
                    move |s| {
                        s.sort = Some((i, sort == Some((i, false))));
                        s.page = 0;
                    },
                )
                .ghost()
                .pl_0()
                .text_color(rgb(MUTED))
                .aria_selected(!suffix.is_empty()),
            )
        }));
    let rows = order[start..end].iter().enumerate().map(|(index, &i)| {
        row()
            .when(start + index + 1 < end, |r| r.border_b_1())
            .children(table.rows[i].iter().enumerate().map(|(j, text)| {
                let numeric = table.numbers[i][j];
                let status = is_status(&v.columns[j]) && text != "—";
                column(j).child(if status {
                    div().flex().child(pill(text.clone(), status_tone(text)))
                } else if let Some(value) = numeric {
                    let label = display_cell(text, true);
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(mono().child(label))
                        .when(peaks[j] > 0. && value >= 0., |d| {
                            d.child(bar(value / peaks[j], hig::BLUE))
                        })
                } else {
                    div().child(display_cell(text, false))
                })
            }))
    });
    base.child(header)
        .child(style::contain_scroll(
            "scroll-data-table",
            div()
                .id("data-table")
                .overflow_x_scroll()
                .text_size(px(13.))
                .child(
                    div()
                        .min_w(px(120. + 83. * v.columns.len().saturating_sub(1) as f32))
                        .child(column_headers)
                        .children(rows),
                ),
        ))
        .child(
            card_footer()
                .child(div().flex_1())
                .when(n > PAGE, |footer| {
                    footer
                        .child(
                            chip("data-prev", "Previous", false, state, |s| {
                                s.page = s.page.saturating_sub(1)
                            })
                            .disabled(start == 0),
                        )
                        .child(muted(format!("{}–{end} of {n}", start + 1)))
                        .child(
                            chip("data-next", "Next", false, state, |s| s.page += 1)
                                .disabled(end == n),
                        )
                })
                .child(copy("data-csv", "Copy CSV", table.csv(&order)).label("Copy CSV")),
        )
}

fn is_status(c: &Column) -> bool {
    c.column_type == Kind::Status
        || (c.column_type == Kind::Text
            && [&c.key, &c.label].iter().any(|name| {
                name.eq_ignore_ascii_case("status") || name.eq_ignore_ascii_case("state")
            }))
}

fn status_values(table: &Table, col: usize) -> Vec<String> {
    table
        .rows
        .iter()
        .filter_map(|row| row.get(col))
        .filter(|x| x.as_str() != "—")
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn filtered_order(
    table: &Table,
    sort: Option<(usize, bool)>,
    selected: Option<(&str, usize)>,
) -> Vec<usize> {
    let mut order = table.order(sort);
    if let Some((status, col)) = selected {
        order.retain(|&i| table.rows[i].get(col).is_some_and(|value| value == status));
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_filter_and_numeric_sort_share_the_csv_row_order() {
        let spec = data::parse_rb_data_table("Asset,State,Size\nHead,Ready,230\nInlet,Review,760\n\"Cove, North\",Ready,9\nRidge,,100".into()).unwrap();
        let table = datatable(&spec);
        assert!(is_status(&spec.columns[1]));
        assert_eq!(status_values(&table, 1), ["Ready", "Review"]);
        let order = filtered_order(&table, Some((2, false)), Some(("Ready", 1)));
        assert_eq!(order, [2, 0]);
        assert_eq!(
            table.csv(&order),
            "\"Asset\",\"State\",\"Size\"\r\n\"Cove, North\",\"Ready\",\"9\"\r\n\"Head\",\"Ready\",\"230\""
        );
        assert_eq!(filtered_order(&table, Some((2, true)), None), [1, 0, 3, 2]);
    }
}
