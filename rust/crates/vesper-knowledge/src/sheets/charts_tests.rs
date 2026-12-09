//! Port of `bidirectional_test.go` (`TestChartsAndPivotSummaries`).

use vesper_core::error::AppError;

use super::test_support::setup;
use super::*;

fn cells(rows: &[(&str, &str)]) -> std::collections::BTreeMap<String, Cell> {
    rows.iter()
        .map(|(k, v)| {
            (
                (*k).to_string(),
                Cell {
                    raw: (*v).to_string(),
                    format: None,
                },
            )
        })
        .collect()
}

async fn financial_model(e: &super::test_support::Env) -> uuid::Uuid {
    let data = Sheet {
        name: "Data".into(),
        cells: cells(&[
            ("A1", "Month"),
            ("B1", "Region"),
            ("C1", "Revenue"),
            ("D1", "Expenses"),
            ("A2", "Jan"),
            ("B2", "North"),
            ("C2", "100"),
            ("D2", "60"),
            ("A3", "Jan"),
            ("B3", "South"),
            ("C3", "80"),
            ("D3", "50"),
            ("A4", "Feb"),
            ("B4", "North"),
            ("C4", "140"),
            ("D4", "70"),
            ("A5", "Feb"),
            ("B5", "South"),
            ("C5", "60"),
            ("D5", "40"),
        ]),
        ..Default::default()
    };
    let summary = Sheet {
        name: "Summary".into(),
        cells: cells(&[
            ("A1", "Item"),
            ("B1", "Amount"),
            ("C1", "Budget"),
            ("A2", "Sales"),
            ("B2", "500"),
            ("C2", "450"),
            ("A3", "COGS"),
            ("B3", "-200"),
            ("C3", "-180"),
            ("A4", "OpEx"),
            ("B4", "-120"),
            ("C4", "-100"),
        ]),
        ..Default::default()
    };
    e.svc
        .create_workbook(
            e.ws,
            e.me,
            CreateWorkbookInput {
                title: "Financial Model".into(),
                sheets: vec![data, summary],
                ..Default::default()
            },
        )
        .await
        .expect("create")
        .workbook
        .id
}

#[tokio::test]
async fn charts_and_pivot_summaries() {
    let Some(e) = setup().await else { return };
    let wb = financial_model(&e).await;

    for ct in ["line", "stacked_bar", "waterfall", "pie"] {
        let ch = e
            .svc
            .create_chart(
                e.ws,
                e.me,
                wb,
                CreateChartInput {
                    sheet_name: "Summary".into(),
                    title: format!("Chart {ct}"),
                    chart_type: ct.into(),
                    range_a1: "A1:C4".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap_or_else(|err| panic!("create {ct}: {err:?}"));
        let ev = e
            .svc
            .evaluate_chart(e.ws, e.me, wb, ch.id)
            .await
            .unwrap_or_else(|err| panic!("evaluate {ct}: {err:?}"));
        assert_eq!(ev.categories.len(), 3, "{ct}");
        assert_eq!(ev.series.len(), 2, "{ct}");
        if ct == "waterfall" {
            assert_eq!(ev.waterfall.len(), 4);
            assert!(ev.waterfall[3].is_total);
            assert_eq!(ev.waterfall[3].end, 180.0);
        }
        if ct == "pie" {
            assert_eq!(ev.slices.len(), 3);
            assert!((ev.total - 820.0).abs() < 0.01, "{}", ev.total);
        }
    }

    let sum = e
        .svc
        .query_pivot(
            e.ws,
            e.me,
            wb,
            PivotQueryInput {
                sheet_name: "Data".into(),
                row_field: "Month".into(),
                col_field: "Region".into(),
                value_field: "Revenue".into(),
                agg: "sum".into(),
                ..Default::default()
            },
        )
        .await
        .expect("pivot sum");
    assert_eq!(sum.grand_total, 380.0);
    assert_eq!(sum.col_totals["North"], 240.0);
    assert_eq!(sum.col_totals["South"], 140.0);
    assert_eq!(sum.col_keys, vec!["North", "South"]);

    let avg = e
        .svc
        .query_pivot(
            e.ws,
            e.me,
            wb,
            PivotQueryInput {
                sheet_name: "Data".into(),
                row_field: "Region".into(),
                value_field: "Revenue".into(),
                agg: "avg".into(),
                ..Default::default()
            },
        )
        .await
        .expect("pivot avg");
    assert_eq!(avg.rows.len(), 2);
    assert_eq!(avg.rows[0].key, "North");
    assert_eq!(avg.rows[0].total, 120.0);

    let cnt = e
        .svc
        .query_pivot(
            e.ws,
            e.me,
            wb,
            PivotQueryInput {
                sheet_name: "Data".into(),
                row_field: "Region".into(),
                agg: "count".into(),
                filters: vec![PivotFilter {
                    field: "Month".into(),
                    op: "eq".into(),
                    value: "Feb".into(),
                }],
                ..Default::default()
            },
        )
        .await
        .expect("pivot count");
    assert_eq!(cnt.grand_total, 2.0);
    assert_eq!(cnt.total_rows, 2);
}

#[tokio::test]
async fn chart_crud_and_validation() {
    let Some(e) = setup().await else { return };
    let wb = financial_model(&e).await;
    let bad = e
        .svc
        .create_chart(
            e.ws,
            e.me,
            wb,
            CreateChartInput {
                title: "x".into(),
                chart_type: "donut".into(),
                ..Default::default()
            },
        )
        .await;
    assert!(matches!(bad, Err(AppError::Invalid { .. })));

    let ch = e
        .svc
        .create_chart(
            e.ws,
            e.me,
            wb,
            CreateChartInput {
                title: "Rev".into(),
                chart_type: "BAR".into(),
                sheet_name: "Data".into(),
                value_cols: vec!["Revenue".into(), "revenue".into(), " ".into()],
                position: 2,
                ..Default::default()
            },
        )
        .await
        .expect("create");
    assert_eq!(ch.chart_type, "bar");
    assert_eq!(ch.value_cols, vec!["Revenue"]);
    assert_eq!(ch.options, serde_json::json!({}));

    let updated = e
        .svc
        .update_chart(
            e.ws,
            e.me,
            wb,
            ch.id,
            UpdateChartInput {
                title: Some("Revenue by month".into()),
                category_col: Some("Month".into()),
                position: Some(0),
                ..Default::default()
            },
        )
        .await
        .expect("update");
    assert_eq!(updated.title, "Revenue by month");
    assert_eq!(updated.position, 0);

    let ev = e
        .svc
        .evaluate_chart(e.ws, e.me, wb, ch.id)
        .await
        .expect("evaluate");
    // Header detected from the used range; Revenue values by Month.
    assert_eq!(ev.series.len(), 1);
    assert_eq!(ev.series[0].name, "Revenue");
    assert_eq!(ev.categories, vec!["Jan", "Jan", "Feb", "Feb"]);
    assert_eq!(ev.series[0].values, vec![100.0, 80.0, 140.0, 60.0]);
    assert_eq!(ev.total, 380.0);

    assert_eq!(
        e.svc.list_charts(e.ws, e.me, wb).await.expect("list").len(),
        1
    );
    e.svc
        .delete_chart(e.ws, e.me, wb, ch.id)
        .await
        .expect("delete");
    assert!(matches!(
        e.svc.delete_chart(e.ws, e.me, wb, ch.id).await,
        Err(AppError::NotFound)
    ));
    assert!(matches!(
        e.svc.evaluate_chart(e.ws, e.me, wb, ch.id).await,
        Err(AppError::NotFound)
    ));
}

#[test]
fn pivot_filters_sorting_and_blank_groups() {
    let sheet = Sheet {
        name: "S".into(),
        cells: cells(&[
            ("A1", "Cat"),
            ("B1", "Amt"),
            ("A2", "x"),
            ("B2", "5"),
            ("A3", "y"),
            ("B3", "20"),
            ("B4", "7"),
            ("A5", "X"),
            ("B5", "$1,000"),
        ]),
        ..Default::default()
    };
    let ev = evaluate_workbook(&[sheet]);
    let target = &ev.sheets[0];
    let base = PivotQueryInput {
        row_field: "Cat".into(),
        value_field: "Amt".into(),
        agg: "sum".into(),
        sort_by: "total".into(),
        sort_dir: "desc".into(),
        ..Default::default()
    };
    let res = evaluate_pivot(target, &base).expect("pivot");
    let keys: Vec<_> = res.rows.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(keys, vec!["X", "y", "(blank)", "x"]);
    assert_eq!(res.grand_total, 1032.0);

    let filtered = evaluate_pivot(
        target,
        &PivotQueryInput {
            filters: vec![PivotFilter {
                field: "Amt".into(),
                op: "gte".into(),
                value: "20".into(),
            }],
            ..base.clone()
        },
    )
    .expect("filtered");
    assert_eq!(filtered.total_rows, 2);

    let missing = evaluate_pivot(
        target,
        &PivotQueryInput {
            row_field: "Nope".into(),
            ..base
        },
    );
    assert!(matches!(missing, Err(AppError::Invalid { .. })));
}
