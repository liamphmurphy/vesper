//! Service tests, plus pure `apply_ops` / diff cases.

use serde_json::json;
use vesper_core::error::AppError;

use super::test_support::setup;
use super::*;

fn op(name: &str) -> SheetOp {
    SheetOp {
        op: name.into(),
        ..Default::default()
    }
}

fn set_cell(sheet: &str, cell: &str, raw: &str) -> SheetOp {
    SheetOp {
        sheet: sheet.into(),
        cell: cell.into(),
        raw: raw.into(),
        ..op("set_cell")
    }
}

fn assert_num(ec: &EvaluatedCell, want: f64) {
    assert_eq!(ec.error, "");
    let got = ec.value.as_f64().expect("number");
    assert!((got - want).abs() < 1e-9, "{} = {got}, want {want}", ec.raw);
}

#[tokio::test]
async fn workbook_crud_and_mutations() {
    let Some(e) = setup().await else { return };
    let (ws, me, svc) = (e.ws, e.me, &e.svc);

    let detail = svc
        .create_workbook(
            ws,
            me,
            CreateWorkbookInput {
                title: "Q4 Forecast".into(),
                description: "Revenue model".into(),
                ..Default::default()
            },
        )
        .await
        .expect("create");
    assert_eq!(detail.workbook.version, 1);
    assert_eq!(detail.workbook.sheets.len(), 1);
    assert_eq!(detail.workbook.sheets[0].name, "Sheet1");
    let wb_id = detail.workbook.id;

    let got = svc.get_workbook(ws, me, wb_id).await.expect("get");
    assert_eq!(got.workbook.title, "Q4 Forecast");

    let list = svc
        .list_workbooks(
            ws,
            me,
            &ListWorkbooksFilter {
                query: "Forecast".into(),
                ..Default::default()
            },
        )
        .await
        .expect("list");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, wb_id);
    assert_eq!(list[0].sheet_names, vec!["Sheet1"]);

    let updated = svc
        .update_workbook_meta(
            ws,
            me,
            wb_id,
            UpdateWorkbookMetaInput {
                title: Some("Q4 Revenue Forecast".into()),
                ..Default::default()
            },
        )
        .await
        .expect("update meta");
    assert_eq!(updated.workbook.title, "Q4 Revenue Forecast");

    let mutated = svc
        .mutate_workbook(
            ws,
            me,
            wb_id,
            MutateWorkbookInput {
                base_version: 1,
                ops: vec![
                    set_cell("Sheet1", "A1", "100"),
                    set_cell("Sheet1", "A2", "250"),
                    set_cell("Sheet1", "A3", "=SUM(A1:A2)"),
                    SheetOp {
                        sheet: "Sheet1".into(),
                        cell: "A3".into(),
                        format: Some(CellFormat {
                            kind: "currency".into(),
                            bold: true,
                            ..Default::default()
                        }),
                        ..op("set_format")
                    },
                    SheetOp {
                        sheet: "Sheet1".into(),
                        column: "A".into(),
                        width: 180,
                        ..op("set_column_width")
                    },
                    SheetOp {
                        name: "Assumptions".into(),
                        ..op("add_sheet")
                    },
                    set_cell("Assumptions", "B1", "0.15"),
                    SheetOp {
                        sheet: "Sheet1".into(),
                        new_name: "Model".into(),
                        ..op("rename_sheet")
                    },
                ],
            },
        )
        .await
        .expect("mutate");
    assert_eq!(mutated.workbook.version, 2);
    assert_eq!(mutated.evaluated.sheets.len(), 2);
    assert_eq!(mutated.evaluated.sheets[0].name, "Model");
    assert_eq!(mutated.evaluated.sheets[0].cells["A3"].display, "$350.00");

    // A stale base_version is a conflict.
    let stale = svc
        .mutate_workbook(
            ws,
            me,
            wb_id,
            MutateWorkbookInput {
                base_version: 1,
                ops: vec![set_cell("Model", "B1", "5")],
            },
        )
        .await;
    assert!(matches!(stale, Err(AppError::Conflict { .. })), "{stale:?}");

    let mutated = svc
        .mutate_workbook(
            ws,
            me,
            wb_id,
            MutateWorkbookInput {
                base_version: 2,
                ops: vec![
                    SheetOp {
                        sheet: "Model".into(),
                        row: 1,
                        count: 1,
                        ..op("insert_rows")
                    },
                    set_cell("Model", "A1", "Header"),
                    SheetOp {
                        sheet: "Model".into(),
                        row: 1,
                        count: 1,
                        ..op("delete_rows")
                    },
                    SheetOp {
                        sheet: "Model".into(),
                        cell: "A2".into(),
                        ..op("clear_cell")
                    },
                    SheetOp {
                        sheet: "Assumptions".into(),
                        ..op("delete_sheet")
                    },
                ],
            },
        )
        .await
        .expect("row ops");
    assert_eq!(mutated.workbook.sheets.len(), 1);
    assert!(!mutated.workbook.sheets[0].cells.contains_key("A2"));

    let ec = svc
        .evaluate_formula(ws, me, wb_id, "Model", "=A1 * 3")
        .await
        .expect("formula");
    assert_num(&ec, 300.0);

    svc.delete_workbook(ws, me, wb_id).await.expect("delete");
    assert!(matches!(
        svc.get_workbook(ws, me, wb_id).await,
        Err(AppError::NotFound)
    ));
    assert!(matches!(
        svc.delete_workbook(ws, me, wb_id).await,
        Err(AppError::NotFound)
    ));
}

#[tokio::test]
async fn csv_and_proposals() {
    let Some(e) = setup().await else { return };
    let (ws, me, svc) = (e.ws, e.me, &e.svc);

    let detail = svc
        .create_workbook(
            ws,
            me,
            CreateWorkbookInput {
                title: "Budget".into(),
                ..Default::default()
            },
        )
        .await
        .expect("create");
    let wb_id = detail.workbook.id;

    let imported = svc
        .import_csv_into_workbook(
            ws,
            me,
            wb_id,
            ImportCsvInput {
                sheet_name: "Expenses".into(),
                csv: "Category,Amount\nRent,2000\nFood,500\nTotal,=SUM(B2:B3)\n".into(),
                base_version: 0,
            },
        )
        .await
        .expect("import");
    assert_eq!(imported.workbook.version, 2);

    let (filename, csv_out) = svc
        .export_sheet_csv(ws, me, wb_id, "Expenses")
        .await
        .expect("export");
    assert!(filename.ends_with(".csv"), "{filename}");
    assert_eq!(filename, "budget-expenses.csv");
    assert!(csv_out.contains("Total,2500"), "{csv_out}");
    assert!(matches!(
        svc.export_sheet_csv(ws, me, wb_id, "Nope").await,
        Err(AppError::Invalid { .. })
    ));

    // Food 500 -> 650 also changes the downstream Total (B4).
    let prop = svc
        .create_proposal(
            ws,
            me,
            wb_id,
            CreateProposalInput {
                summary: "Increase food budget to $650".into(),
                ops: vec![set_cell("Expenses", "B3", "650")],
                ..Default::default()
            },
        )
        .await
        .expect("proposal");
    assert_eq!(prop.status, "pending");
    assert_eq!(prop.base_version, 2);
    assert_eq!(prop.diff.len(), 2, "{:?}", prop.diff);

    let got = svc.get_workbook(ws, me, wb_id).await.expect("get");
    assert_eq!(got.proposals.len(), 1);
    assert_eq!(got.proposals[0].id, prop.id);
    assert_eq!(got.proposals[0].diff.len(), 2);

    let stale = svc.apply_proposal(ws, me, wb_id, prop.id, Some(1)).await;
    assert!(matches!(stale, Err(AppError::Conflict { .. })));
    let applied = svc
        .apply_proposal(ws, me, wb_id, prop.id, Some(2))
        .await
        .expect("apply");
    assert_eq!(applied.proposal.status, "applied");
    assert!(applied.proposal.decided_at.is_some());
    assert_eq!(applied.workbook.workbook.version, 3);
    let exp = applied
        .workbook
        .evaluated
        .sheets
        .iter()
        .find(|s| s.name == "Expenses")
        .expect("Expenses sheet");
    assert_num(&exp.cells["B4"], 2650.0);
    assert!(applied.workbook.proposals.is_empty());

    let again = svc.apply_proposal(ws, me, wb_id, prop.id, None).await;
    assert!(matches!(again, Err(AppError::Conflict { .. })), "{again:?}");

    let prop2 = svc
        .create_proposal(
            ws,
            me,
            wb_id,
            CreateProposalInput {
                summary: "Lower rent".into(),
                ops: vec![set_cell("Expenses", "B2", "1500")],
                ..Default::default()
            },
        )
        .await
        .expect("proposal 2");
    let rejected = svc
        .reject_proposal(ws, me, wb_id, prop2.id)
        .await
        .expect("reject");
    assert_eq!(rejected.status, "rejected");
    assert!(rejected.decided_at.is_some());
    assert!(matches!(
        svc.reject_proposal(ws, me, wb_id, prop2.id).await,
        Err(AppError::Conflict { .. })
    ));

    let all = svc.list_proposals(ws, me, wb_id, "").await.expect("list");
    assert_eq!(all.len(), 2);
    let pending = svc
        .list_proposals(ws, me, wb_id, "pending")
        .await
        .expect("pending");
    assert!(pending.is_empty());
    assert!(matches!(
        svc.list_proposals(ws, me, wb_id, "bogus").await,
        Err(AppError::Invalid { .. })
    ));
}

#[tokio::test]
async fn workbooks_are_private_to_their_owner() {
    let Some(e) = setup().await else { return };
    let detail = e
        .svc
        .create_workbook(
            e.ws,
            e.me,
            CreateWorkbookInput {
                title: "Mine".into(),
                ..Default::default()
            },
        )
        .await
        .expect("create");
    let other = uuid::Uuid::new_v4();
    assert!(matches!(
        e.svc.get_workbook(e.ws, other, detail.workbook.id).await,
        Err(AppError::NotFound)
    ));
    assert!(
        e.svc
            .list_workbooks(e.ws, other, &ListWorkbooksFilter::default())
            .await
            .expect("list")
            .is_empty()
    );
    assert!(matches!(
        e.svc
            .create_workbook(e.ws, e.me, CreateWorkbookInput::default())
            .await,
        Err(AppError::Invalid { .. })
    ));
}

// --- Pure engine cases ---

fn sheet_with(cells: &[(&str, &str)]) -> Sheet {
    super::formula_tests::sheet("Sheet1", cells)
}

#[test]
fn apply_ops_is_atomic_per_call_and_reports_the_failing_op() {
    let sheets = vec![sheet_with(&[("A1", "1")])];
    let err = apply_ops(
        &sheets,
        &[set_cell("Sheet1", "A2", "2"), set_cell("Nope", "A1", "x")],
    )
    .expect_err("missing sheet");
    match err {
        AppError::Invalid { field, message } => {
            assert_eq!(field, "ops[1]");
            assert!(message.contains("not found"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    // The input is untouched.
    assert_eq!(sheets[0].cells.len(), 1);
}

#[test]
fn row_ops_shift_and_drop_cells() {
    let sheets = vec![sheet_with(&[("A1", "a"), ("B2", "b"), ("A3", "c")])];
    let inserted = apply_ops(
        &sheets,
        &[SheetOp {
            sheet: "Sheet1".into(),
            row: 2,
            count: 2,
            ..op("insert_rows")
        }],
    )
    .expect("insert");
    let keys: Vec<_> = inserted[0].cells.keys().cloned().collect();
    assert_eq!(keys, vec!["A1", "A5", "B4"]);

    let deleted = apply_ops(
        &sheets,
        &[SheetOp {
            sheet: "Sheet1".into(),
            row: 2,
            count: 1,
            ..op("delete_rows")
        }],
    )
    .expect("delete");
    let keys: Vec<_> = deleted[0].cells.keys().cloned().collect();
    assert_eq!(keys, vec!["A1", "A2"]);
}

#[test]
fn op_validation() {
    let sheets = vec![sheet_with(&[])];
    let bad = |o: SheetOp| apply_ops(&sheets, &[o]).is_err();
    assert!(bad(set_cell("Sheet1", "ZZZZ1", "x")));
    assert!(bad(op("explode")));
    assert!(bad(SheetOp {
        sheet: "Sheet1".into(),
        column: "A".into(),
        width: 5,
        ..op("set_column_width")
    }));
    assert!(bad(SheetOp {
        sheet: "Sheet1".into(),
        ..op("delete_sheet")
    }));
    assert!(bad(SheetOp {
        name: "sheet1".into(),
        ..op("add_sheet")
    }));
    assert!(bad(SheetOp {
        sheet: "Sheet1".into(),
        row: 0,
        ..op("insert_rows")
    }));
    // Clearing the last raw and format removes the cell.
    let with_cell = vec![sheet_with(&[("A1", "x")])];
    let cleared = apply_ops(&with_cell, &[set_cell("Sheet1", "a1", "")]).expect("clear");
    assert!(cleared[0].cells.is_empty());
}

#[test]
fn import_csv_op_keeps_an_existing_sheets_identity() {
    let sheets = vec![sheet_with(&[("A1", "old")])];
    let out = apply_ops(
        &sheets,
        &[SheetOp {
            sheet: "sheet1".into(),
            csv: "x,y\n".into(),
            ..op("import_csv")
        }],
    )
    .expect("import");
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].id, "sheet1");
    assert_eq!(out[0].name, "Sheet1");
    assert_eq!(out[0].cells.len(), 2);
}

#[test]
fn diffs_report_added_modified_and_removed_cells() {
    let before = vec![sheet_with(&[("A1", "1"), ("A2", "=A1*2"), ("A3", "gone")])];
    let after = apply_ops(
        &before,
        &[
            set_cell("Sheet1", "A1", "5"),
            SheetOp {
                sheet: "Sheet1".into(),
                cell: "A3".into(),
                ..op("clear_cell")
            },
            set_cell("Sheet1", "B1", "new"),
        ],
    )
    .expect("apply");
    let diffs = compute_cell_diffs(&before, &after);
    let kinds: Vec<_> = diffs
        .iter()
        .map(|d| (d.cell.as_str(), d.kind.as_str()))
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("A1", "modified"),
            ("A2", "modified"),
            ("A3", "removed"),
            ("B1", "added")
        ]
    );
    assert_eq!(diffs[1].old_display, "2");
    assert_eq!(diffs[1].new_display, "10");
}

#[test]
fn normalize_sheets_names_dedupes_and_validates() {
    let defaults = normalize_sheets(&[]).expect("default");
    assert_eq!(defaults[0].name, "Sheet1");
    let dup = normalize_sheets(&[sheet_with(&[]), sheet_with(&[])]);
    assert!(matches!(dup, Err(AppError::Invalid { .. })));
    let bad = normalize_sheets(&[sheet_with(&[("1A", "x")])]);
    assert!(matches!(bad, Err(AppError::Invalid { .. })));
    let named = normalize_sheets(&[Sheet::default()]).expect("blank name");
    assert_eq!(named[0].name, "Sheet1");
    assert!(!named[0].id.is_empty());
}

#[test]
fn sheet_json_round_trips_the_go_wire_shape() {
    let v = json!({"id":"s","name":"N","cells":{"A1":{"raw":"1","format":{"kind":"percent","decimals":1}}},"column_widths":null});
    let s: Sheet = serde_json::from_value(v).expect("decode");
    assert!(s.column_widths.is_empty());
    let out = serde_json::to_value(&s).expect("encode");
    assert_eq!(
        out,
        json!({"id":"s","name":"N","cells":{"A1":{"raw":"1","format":{"kind":"percent","decimals":1}}}})
    );
}
