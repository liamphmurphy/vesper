//! Port of `bidirectional_test.go (TestTwoWayKnowledgeBaseSyncAndWriteback)`,
//! plus pure tests for the helpers.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use vesper_core::pageview;

use super::base_binding::{
    BaseCellEdit, BindBaseInput, build_bound_columns, coerce_property_value,
    format_any_as_cell_raw, parse_base_formula, resolve_edit_coord,
};
use super::test_support::setup;
use super::{CreateWorkbookInput, MutateWorkbookInput, SheetOp};
use crate::artifacts::decode_properties;
use crate::wiki::{self, BaseColumn, BaseInput, BaseQueryResult, BaseSort, BaseSpec, Save};

#[test]
fn parse_base_formula_variants() {
    assert_eq!(
        parse_base_formula(r#"=BASE("Sales Pipeline")"#).as_deref(),
        Some("Sales Pipeline")
    );
    assert_eq!(
        parse_base_formula("  = base ( 'Deals' ) ").as_deref(),
        Some("Deals")
    );
    assert_eq!(parse_base_formula("=BASE()"), None);
    assert_eq!(parse_base_formula("Sales"), None);
    assert_eq!(parse_base_formula("=SUM(A1)"), None);
}

#[test]
fn bound_columns_dedupe_and_defaults() {
    let res = BaseQueryResult {
        columns: vec![
            BaseColumn {
                key: "Title".into(),
                ..Default::default()
            },
            BaseColumn {
                key: "status".into(),
                ..Default::default()
            },
            BaseColumn {
                key: "secret".into(),
                hidden: true,
                ..Default::default()
            },
        ],
        discovered_properties: vec!["amount".into(), "STATUS".into()],
        base_id: None,
        name: String::new(),
        view_type: "table".into(),
        spec: BaseSpec::default(),
        rows: Vec::new(),
        groups: Vec::new(),
        total: 0,
        has_more: false,
    };
    assert_eq!(
        build_bound_columns(&[], &res),
        vec!["_page_path", "title", "status", "amount"]
    );
    assert_eq!(
        build_bound_columns(&["amount".into(), "Title".into()], &res),
        vec!["_page_path", "title", "amount"]
    );
}

#[test]
fn cell_formatting_and_coercion() {
    assert_eq!(format_any_as_cell_raw(&json!(true)), "TRUE");
    assert_eq!(format_any_as_cell_raw(&json!(50000)), "50000");
    assert_eq!(format_any_as_cell_raw(&json!(1.5)), "1.5");
    assert_eq!(format_any_as_cell_raw(&json!(["a", "", " b "])), "a, b");
    assert_eq!(format_any_as_cell_raw(&Value::Null), "");
    assert_eq!(coerce_property_value(&json!("TRUE")), json!(true));
    assert_eq!(coerce_property_value(&json!(" 65000 ")), json!(65000));
    assert_eq!(coerce_property_value(&json!("2.5")), json!(2.5));
    assert_eq!(
        coerce_property_value(&json!("Closed Won")),
        json!("Closed Won")
    );
}

#[test]
fn edit_coordinates() {
    let headers: BTreeMap<i64, String> =
        [(1, "_page_path".to_string()), (3, "Status".to_string())].into();
    let by_cell = BaseCellEdit {
        cell: "c2".into(),
        ..Default::default()
    };
    assert_eq!(
        resolve_edit_coord(&by_cell, &headers),
        Some((3, 2, "C2".into()))
    );
    let by_header = BaseCellEdit {
        row: 4,
        column: "status".into(),
        ..Default::default()
    };
    assert_eq!(
        resolve_edit_coord(&by_header, &headers),
        Some((3, 4, "C4".into()))
    );
    let by_letter = BaseCellEdit {
        row: 2,
        column: "E".into(),
        ..Default::default()
    };
    assert_eq!(
        resolve_edit_coord(&by_letter, &headers),
        Some((5, 2, "E2".into()))
    );
    assert_eq!(resolve_edit_coord(&BaseCellEdit::default(), &headers), None);
}

#[tokio::test]
async fn bind_requires_wiki_and_a_target() {
    let Some(mut e) = setup().await else { return };
    let wb = e
        .svc
        .create_workbook(
            e.ws,
            e.me,
            CreateWorkbookInput {
                title: "X".into(),
                ..Default::default()
            },
        )
        .await
        .expect("wb");
    let err = e
        .svc
        .bind_base(e.ws, e.me, wb.workbook.id, BindBaseInput::default())
        .await
        .expect_err("no target");
    assert!(err.to_string().contains("base_name"), "{err}");
    e.svc.wiki = None;
    let err = e
        .svc
        .bind_base(e.ws, e.me, wb.workbook.id, BindBaseInput::default())
        .await
        .expect_err("no wiki");
    assert!(err.to_string().contains("not configured"), "{err}");
}

#[tokio::test]
async fn two_way_knowledge_base_sync_and_writeback() {
    let Some(e) = setup().await else { return };
    let (ws, me) = (e.ws, e.me);

    let save = |path: &str, title: &str, body: &str, status: &str, amount: i64| Save {
        path: path.into(),
        title: Some(title.into()),
        body: body.into(),
        properties: Some(
            json!({"status": status, "amount": amount})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        ),
        ..Default::default()
    };
    let page_a = e
        .wiki
        .save_as_user(
            ws,
            me,
            save(
                "Deals/acme-corp",
                "Acme Corp",
                "Enterprise deal.",
                "Negotiation",
                50000,
            ),
        )
        .await
        .expect("save a");
    let page_b = e
        .wiki
        .save_as_user(
            ws,
            me,
            save(
                "Deals/globex-inc",
                "Globex Inc",
                "Renewal deal.",
                "Prospect",
                25000,
            ),
        )
        .await
        .expect("save b");

    // Pause persona edits on page B (Go `SetPageControls`).
    sqlx::query("UPDATE artifacts SET persona_paused = true WHERE id = $1")
        .bind(page_b.note.id)
        .execute(e.pool())
        .await
        .expect("pause");

    let kb = e
        .wiki
        .create_base(
            ws,
            Some(me),
            BaseInput {
                name: "Sales Pipeline".into(),
                folder: "Deals".into(),
                spec: BaseSpec {
                    folder: "Deals".into(),
                    columns: ["title", "status", "amount"]
                        .map(|k| BaseColumn {
                            key: k.into(),
                            ..Default::default()
                        })
                        .into(),
                    sort: vec![BaseSort {
                        field: "title".into(),
                        dir: "asc".into(),
                    }],
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .await
        .expect("create base");

    let wb = e
        .svc
        .create_workbook(
            ws,
            me,
            CreateWorkbookInput {
                title: "RevOps".into(),
                ..Default::default()
            },
        )
        .await
        .expect("workbook");
    let bound = e
        .svc
        .bind_base(
            ws,
            me,
            wb.workbook.id,
            BindBaseInput {
                sheet_name: "Pipeline".into(),
                base_name: r#"=BASE("Sales Pipeline")"#.into(),
                ..Default::default()
            },
        )
        .await
        .expect("bind");
    assert_eq!(bound.rows_synced, 2);
    assert_eq!(bound.binding.base_id, Some(kb.id));
    assert_eq!(
        bound.binding.columns,
        ["_page_path", "title", "status", "amount"]
    );
    assert!(bound.binding.last_synced_at.is_some());

    // An extra user formula column must survive a re-sync.
    let set = |cell: &str, raw: &str| SheetOp {
        op: "set_cell".into(),
        sheet: "Pipeline".into(),
        cell: cell.into(),
        raw: raw.into(),
        ..Default::default()
    };
    e.svc
        .mutate_workbook(
            ws,
            me,
            wb.workbook.id,
            MutateWorkbookInput {
                ops: vec![set("E1", "weighted"), set("E2", "=D2*0.8")],
                ..Default::default()
            },
        )
        .await
        .expect("mutate");
    let synced = e
        .svc
        .sync_base_binding(ws, me, wb.workbook.id, bound.binding.id)
        .await
        .expect("sync");
    let pipe = synced
        .workbook
        .evaluated
        .sheets
        .iter()
        .find(|s| s.name == "Pipeline")
        .expect("Pipeline sheet");
    let e2 = pipe.cells.get("E2").expect("E2");
    assert_eq!((e2.raw.as_str(), e2.display.as_str()), ("=D2*0.8", "40000"));

    let listed = e
        .svc
        .list_base_bindings(ws, me, wb.workbook.id)
        .await
        .expect("list");
    assert_eq!(listed.len(), 1);

    let edit = |cell: &str, value: &str, as_persona: bool| BaseCellEdit {
        cell: cell.into(),
        value: json!(value),
        as_persona,
        ..Default::default()
    };
    let push = e
        .svc
        .push_base_cell_edits(
            ws,
            me,
            wb.workbook.id,
            "pipeline",
            &[
                edit("C2", "Closed Won", false),
                edit("D2", "65000", false),
                edit("C3", "Qualified", true),
                edit("A2", "illegal-path-edit", false),
            ],
        )
        .await
        .expect("push");
    assert_eq!(
        (push.applied, push.paused, push.refused, push.suggested),
        (2, 1, 1, 0),
        "{push:?}"
    );
    assert_eq!(push.results[2].status, "paused");
    assert!(push.results[3].reason.contains("read-only"));

    let (_, ver) = pageview::person(me, async {
        let mut conn = e.pool().acquire().await.expect("conn");
        wiki::open_page(&mut conn, ws, &page_a.note.id.to_string()).await
    })
    .await
    .expect("open a");
    let props = decode_properties(&ver.properties);
    assert_eq!(props.get("status"), Some(&json!("Closed Won")));
    assert_eq!(props.get("amount"), Some(&json!(65000)));

    let rng = e
        .svc
        .query_sheet_range(ws, me, wb.workbook.id, "Pipeline", "B1:E3")
        .await
        .expect("range");
    assert_eq!((rng.row_count, rng.col_count), (3, 4));
    assert_eq!(rng.headers[0], "title");
    assert_eq!(rng.range, "B1:E3");

    // Empty edits and unbound sheets are rejected; deleting twice is NotFound.
    assert!(
        e.svc
            .push_base_cell_edits(ws, me, wb.workbook.id, "Pipeline", &[])
            .await
            .is_err()
    );
    assert!(
        e.svc
            .push_base_cell_edits(ws, me, wb.workbook.id, "Nope", &[edit("C2", "x", false)])
            .await
            .is_err()
    );
    e.svc
        .delete_base_binding(ws, me, wb.workbook.id, bound.binding.id)
        .await
        .expect("delete");
    assert!(
        e.svc
            .delete_base_binding(ws, me, wb.workbook.id, bound.binding.id)
            .await
            .is_err()
    );
}
