//! Port of `bidirectional_test.go` (OFX, QIF, PDF, JSON path and smart import
//! tests), plus cases for the helpers around them.

use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use futures_util::future::BoxFuture;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::feeds::{match_category_rule, normalize_flex_date};
use super::test_support::setup;
use super::*;

#[test]
fn parse_ofx_sgml_and_xml() {
    let sgml = "OFXHEADER:100
DATA:OFXSGML
<OFX>
<BANKMSGSRSV1>
<STMTTRNRS>
<STMTRS>
<BANKTRANLIST>
<STMTTRN>
<TRNTYPE>DEBIT
<DTPOSTED>20260215120000
<TRNAMT>-42.50
<FITID>TXN-001
<NAME>Blue Bottle Coffee
<MEMO>Morning latte
</STMTTRN>
<STMTTRN>
<TRNTYPE>CREDIT
<DTPOSTED>20260216
<TRNAMT>2500.00
<FITID>TXN-002
<NAME>Payroll Direct Deposit
</STMTTRN>
</BANKTRANLIST>
</STMTRS>
</STMTTRNRS>
</BANKMSGSRSV1>
</OFX>";
    let (rows, cols) = parse_ofx(sgml).expect("sgml");
    assert_eq!((rows.len(), cols.len()), (2, 6));
    assert_eq!(rows[0]["date"], "2026-02-15");
    assert_eq!(rows[0]["amount"], "-42.50");
    assert_eq!(rows[0]["fitid"], "TXN-001");
    assert_eq!(rows[0]["name"], "Blue Bottle Coffee");
    assert_eq!(rows[1]["date"], "2026-02-16");
    assert_eq!(rows[1]["amount"], "2500.00");
    assert_eq!(rows[1]["type"], "CREDIT");

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<OFX><BANKMSGSRSV1><STMTTRNRS><STMTRS><BANKTRANLIST>
<STMTTRN>
  <TRNTYPE>POS</TRNTYPE>
  <DTPOSTED>20260301093000.000[-5:EST]</DTPOSTED>
  <TRNAMT>-18.75</TRNAMT>
  <FITID>XML-99</FITID>
  <NAME>Trader Joes</NAME>
  <MEMO>Groceries</MEMO>
</STMTTRN>
</BANKTRANLIST></STMTRS></STMTTRNRS></BANKMSGSRSV1></OFX>"#;
    let (xml_rows, _) = parse_ofx(xml).expect("xml");
    assert_eq!(xml_rows.len(), 1);
    assert_eq!(xml_rows[0]["date"], "2026-03-01");
    assert_eq!(xml_rows[0]["fitid"], "XML-99");
    assert_eq!(xml_rows[0]["amount"], "-18.75");
}

#[test]
fn parse_ofx_without_closing_tags_and_blank_input() {
    let sgml = "<BANKTRANLIST>\n<STMTTRN>\n<DTPOSTED>20260105\n<TRNAMT>-3.00\n<MEMO>Only a memo\n<STMTTRN>\n<DTPOSTED>20260106\n<TRNAMT>4\n<NAME>Pay\n</BANKTRANLIST>\n<LEDGERBAL>";
    let (rows, _) = parse_ofx(sgml).expect("sgml");
    assert_eq!(rows.len(), 2);
    // A memo stands in for a missing name.
    assert_eq!(rows[0]["name"], "Only a memo");
    assert_eq!(rows[1]["amount"], "4.00");
    assert!(matches!(parse_ofx("  "), Err(AppError::Invalid { .. })));
}

#[test]
fn parse_qif_records() {
    let qif = "!Type:Bank
D01/15/2026
T-125.40
PWhole Foods Market
MWeekly groceries
LGroceries
N1042
^
D01/18'26
T1,200.00
PClient Invoice
MRetainer
^";
    let (rows, cols) = parse_qif(qif).expect("qif");
    assert_eq!((rows.len(), cols.len()), (2, 6));
    assert_eq!(rows[0]["date"], "2026-01-15");
    assert_eq!(rows[0]["amount"], "-125.40");
    assert_eq!(rows[0]["payee"], "Whole Foods Market");
    assert_eq!(rows[0]["category"], "Groceries");
    assert_eq!(rows[1]["date"], "2026-01-18");
    assert_eq!(rows[1]["amount"], "1200.00");
    assert_eq!(rows[1]["payee"], "Client Invoice");
    // A record with no closing `^` still flushes; U never overrides T.
    let (rows, _) = parse_qif("D2/3/2026\nT5\nU9\nPé").expect("qif");
    assert_eq!(rows[0]["amount"], "5.00");
    assert_eq!(rows[0]["date"], "2026-02-03");
}

#[test]
fn parse_pdf_statement_plain_and_flate() {
    let plain = "ACME Bank Statement - January 2026
01/05/2026 STARBUCKS STORE 123 -$6.75
2026-01-08 AMAZON WEB SERVICES ($84.20)
Jan 12 ACME PAYROLL +$3,200.00
";
    let (rows, cols) = parse_pdf_statement(plain.as_bytes()).expect("plain");
    assert_eq!((rows.len(), cols.len()), (3, 3), "{rows:?}");
    assert_eq!(rows[0]["date"], "2026-01-05");
    assert_eq!(rows[0]["amount"], "-6.75");
    assert_eq!(rows[1]["date"], "2026-01-08");
    assert_eq!(rows[1]["amount"], "-84.20");
    assert_eq!(rows[2]["date"], "2026-01-12");
    assert_eq!(rows[2]["amount"], "3200.00");

    let content = "BT\n(Statement 2026) Tj T*\n(02/03/2026 BLUE BOTTLE -14.50) Tj T*\n(02/04/2026 RENT PAYMENT -2100.00) Tj T*\nET\n";
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(content.as_bytes()).expect("write");
    let compressed = enc.finish().expect("finish");
    let mut pdf = b"%PDF-1.4\n1 0 obj << /Filter /FlateDecode >>\nstream\n".to_vec();
    pdf.extend_from_slice(&compressed);
    pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");

    let (rows, _) = parse_pdf_statement(&pdf).expect("flate");
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0]["date"], "2026-02-03");
    assert_eq!(rows[0]["amount"], "-14.50");
    assert_eq!(rows[1]["date"], "2026-02-04");
    assert_eq!(rows[1]["amount"], "-2100.00");

    // An uncompressed content stream works too; the year comes from the text.
    let raw =
        b"%PDF-1.4\nstream\nBT\n(Statement 2024) Tj T*\n(Mar 3 COFFEE 4.50) Tj\nET\nendstream\n";
    let (rows, _) = parse_pdf_statement(raw).expect("raw");
    assert_eq!(rows[0]["date"], "2024-03-03");
    assert!(matches!(
        parse_pdf_statement(b"  \n"),
        Err(AppError::Invalid { .. })
    ));
}

#[test]
fn extract_json_path_rows_flattens_objects() {
    let payload = br#"{
        "data": {
            "transactions": [
                {"id": "t1", "amount": -19.99, "merchant": {"name": "Spotify"}},
                {"id": "t2", "amount": 500, "merchant": {"name": "Stripe"}}
            ]
        }
    }"#;
    let (rows, cols) = extract_json_path_rows(payload, "data.transactions").expect("rows");
    assert_eq!((rows.len(), cols.len()), (2, 3), "{cols:?}");
    assert_eq!(rows[0]["merchant.name"], "Spotify");
    assert_eq!(rows[0]["amount"], "-19.99");
    assert_eq!(rows[1]["id"], "t2");
    assert_eq!(rows[1]["merchant.name"], "Stripe");
    assert_eq!(rows[1]["amount"], "500");
    assert_eq!(cols, vec!["amount", "id", "merchant.name"]);
}

#[test]
fn extract_json_path_rows_paths_and_errors() {
    let body = br#"{"a":[{"x":[1,"b",true,null]},7],"n":3}"#;
    let (rows, _) = extract_json_path_rows(body, "$.a.0").expect("index");
    assert_eq!(rows[0]["x"], "1, b, TRUE, ");
    // Scalars in an array land under "value".
    let (rows, cols) = extract_json_path_rows(body, "a").expect("array");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["value"], "7");
    assert_eq!(cols, vec!["x", "value"]);
    for (path, field) in [
        ("a.9", "json_path"),
        ("a.0.zzz", "json_path"),
        ("n.x", "json_path"),
        ("n", "json_path"),
    ] {
        match extract_json_path_rows(body, path) {
            Err(AppError::Invalid { field: f, .. }) => assert_eq!(f, field, "{path}"),
            other => panic!("{path}: {other:?}"),
        }
    }
    assert!(matches!(
        extract_json_path_rows(b"", ""),
        Err(AppError::Invalid { .. })
    ));
    assert!(matches!(
        extract_json_path_rows(b"{oops", ""),
        Err(AppError::Invalid { .. })
    ));
}

#[test]
fn dedup_hash_prefers_fitid_then_date_desc_amount() {
    let row = |pairs: &[(&str, &str)]| -> Row {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    };
    let a = row(&[("fitid", "F1"), ("amount", "1")]);
    let b = row(&[("FITID", "f1"), ("amount", "2")]);
    assert_eq!(row_dedup_hash(&a, &[], &[]), row_dedup_hash(&b, &[], &[]));

    let c = row(&[("date", "2026-01-01"), ("name", "Shop"), ("amount", "$5")]);
    let d = row(&[
        ("Date", "2026-01-01"),
        ("description", "SHOP"),
        ("amount", "5.00"),
    ]);
    assert_eq!(row_dedup_hash(&c, &[], &[]), row_dedup_hash(&d, &[], &[]));

    let cols = ["id".to_string()];
    let e = row(&[("id", "1"), ("x", "a")]);
    let f = row(&[("id", "1"), ("x", "b")]);
    assert_eq!(
        row_dedup_hash(&e, &[], &cols),
        row_dedup_hash(&f, &[], &cols)
    );
    assert_ne!(row_dedup_hash(&e, &[], &[]), row_dedup_hash(&f, &[], &[]));
}

#[test]
fn category_rules_match_by_mode_and_field() {
    let row: Row = [("name", "AWS Cloud"), ("memo", "invoice 7")]
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    let rule = |pattern: &str, mode: &str, field: &str| CategoryRule {
        pattern: pattern.into(),
        match_mode: mode.into(),
        category: "C".into(),
        field: field.into(),
    };
    assert!(match_category_rule(&row, &rule("cloud", "", "")));
    assert!(match_category_rule(&row, &rule(r"^aws\s", "regex", "")));
    assert!(!match_category_rule(&row, &rule("([", "regex", "")));
    assert!(match_category_rule(&row, &rule("aws cloud", "exact", "")));
    assert!(!match_category_rule(&row, &rule("aws", "exact", "")));
    assert!(match_category_rule(
        &row,
        &rule("invoice", "contains", "MEMO")
    ));
    assert!(!match_category_rule(&row, &rule("aws", "contains", "memo")));
    assert!(!match_category_rule(&row, &rule("", "contains", "")));
}

#[test]
fn flexible_dates_normalize() {
    for (raw, want) in [
        ("2026-02-03", "2026-02-03"),
        ("1/5/2026", "2026-01-05"),
        ("01/05/26", "2026-01-05"),
        ("01/05/95", "1995-01-05"),
        ("01/18'26", "2026-01-18"),
        ("Jan 15", "2024-01-15"),
        ("January 5, 2025", "2025-01-05"),
        ("mar 03 2023", "2023-03-03"),
        ("2/29", "2024-02-29"),
        ("13/40/2026", "13/40/2026"),
        ("Sept 3", "Sept 3"),
        ("whenever", "whenever"),
    ] {
        assert_eq!(normalize_flex_date(raw, 2024), want, "{raw}");
    }
    // A leap day in a non-leap default year rolls like Go's time.Date.
    assert_eq!(normalize_flex_date("2/29", 2026), "2026-03-01");
}

struct FakeCategorizer {
    calls: Arc<AtomicUsize>,
}

impl LocalCategorizer for FakeCategorizer {
    fn categorize<'a>(
        &'a self,
        descriptions: &'a [String],
        _categories: &'a [String],
    ) -> BoxFuture<'a, Result<HashMap<String, String>, AppError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            Ok(descriptions
                .iter()
                .filter(|d| d.as_str() == "Mystery Corner Bistro")
                .map(|d| (d.clone(), "Food & Dining".to_string()))
                .collect())
        })
    }
}

const SMART_OFX: &str = "<OFX><BANKMSGSRSV1><STMTTRNRS><STMTRS><BANKTRANLIST>
<STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20260301<TRNAMT>-5.50<FITID>F1<NAME>Blue Bottle Coffee</STMTTRN>
<STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20260302<TRNAMT>-64.00<FITID>F2<NAME>Mystery Corner Bistro</STMTTRN>
<STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20260303<TRNAMT>-120.00<FITID>F3<NAME>AWS Cloud Services</STMTTRN>
</BANKTRANLIST></STMTRS></STMTTRNRS></BANKMSGSRSV1></OFX>";

fn smart_rules() -> Vec<CategoryRule> {
    vec![
        CategoryRule {
            pattern: "coffee".into(),
            match_mode: "contains".into(),
            category: "Coffee".into(),
            field: String::new(),
        },
        CategoryRule {
            pattern: r"^AWS\s+".into(),
            match_mode: "regex".into(),
            category: "Cloud Infra".into(),
            field: String::new(),
        },
    ]
}

#[tokio::test]
async fn smart_import_dedup_and_local_categorization() {
    let Some(mut e) = setup().await else { return };
    let calls = Arc::new(AtomicUsize::new(0));
    e.svc.local_categorizer = Some(Arc::new(FakeCategorizer {
        calls: calls.clone(),
    }));
    let wb = e
        .svc
        .create_workbook(
            e.ws,
            e.me,
            CreateWorkbookInput {
                title: "Personal Ledger".into(),
                ..Default::default()
            },
        )
        .await
        .expect("create");

    let input = || ImportSmartFileInput {
        sheet_name: "Checking".into(),
        kind: "ofx".into(),
        content: SMART_OFX.into(),
        category_rules: smart_rules(),
        auto_categorize_local: true,
        ..Default::default()
    };
    let res1 = e
        .svc
        .import_smart_file(e.ws, e.me, wb.workbook.id, input())
        .await
        .expect("import 1");
    assert_eq!(
        (res1.rows_parsed, res1.rows_imported, res1.rows_skipped_dup),
        (3, 3, 0)
    );
    assert_eq!(
        (res1.rows_categorized_rule, res1.rows_categorized_local),
        (2, 1)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(res1.sheet_name, "Checking");

    // The sheet has a bold header row and the categories.
    let sheet = res1
        .workbook
        .workbook
        .sheets
        .iter()
        .find(|s| s.name == "Checking")
        .expect("sheet");
    assert_eq!(sheet.frozen_rows, 1);
    assert_eq!(sheet.cells["A1"].raw, "date");
    assert!(sheet.cells["A1"].format.as_ref().is_some_and(|f| f.bold));
    let category_col = (1..=10)
        .map(|c| format_cell_ref(c, 1))
        .find(|r| sheet.cells.get(r).is_some_and(|c| c.raw == "category"))
        .expect("category header");
    let col = &category_col[..1];
    let cats: Vec<_> = (2..=4)
        .map(|r| sheet.cells[&format!("{col}{r}")].raw.as_str())
        .collect();
    assert_eq!(cats, vec!["Coffee", "Food & Dining", "Cloud Infra"]);

    // Re-importing the same file skips every row and doesn't bump the version.
    let res2 = e
        .svc
        .import_smart_file(e.ws, e.me, wb.workbook.id, input())
        .await
        .expect("import 2");
    assert_eq!((res2.rows_imported, res2.rows_skipped_dup), (0, 3));
    assert_eq!(
        res2.workbook.workbook.version,
        res1.workbook.workbook.version
    );
    // Nothing was left to categorize, so the model wasn't asked again.
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn smart_import_inputs_are_validated() {
    let Some(e) = setup().await else { return };
    let wb = e
        .svc
        .create_workbook(
            e.ws,
            e.me,
            CreateWorkbookInput {
                title: "L".into(),
                ..Default::default()
            },
        )
        .await
        .expect("create");
    let go = |kind: &str, content: &str, b64: &str| {
        let svc = e.svc.clone();
        let input = ImportSmartFileInput {
            kind: kind.into(),
            content: content.into(),
            content_base64: b64.into(),
            ..Default::default()
        };
        async move {
            svc.import_smart_file(e.ws, e.me, wb.workbook.id, input)
                .await
        }
    };
    assert!(matches!(
        go("xls", "", "").await,
        Err(AppError::Invalid { .. })
    ));
    assert!(matches!(
        go("csv", "", "!!notbase64").await,
        Err(AppError::Invalid { field, .. }) if field == "content_base64"
    ));
    // CSV through base64, default sheet name, appended on a second import.
    let csv = "Date,Description,Amount\n2026-01-01,Shop,5.00\n,,\n";
    let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, csv);
    let r1 = go("csv", "", &b64).await.expect("csv");
    assert_eq!(r1.sheet_name, "Transactions");
    assert_eq!(r1.rows_imported, 1);
    let csv2 = "Date,Description,Amount\n2026-01-01,SHOP,5\n2026-01-02,Cafe,3\n";
    let r2 = go("csv", csv2, "").await.expect("csv2");
    assert_eq!((r2.rows_imported, r2.rows_skipped_dup), (1, 1));
    let sheet = &r2.workbook.workbook.sheets[1];
    assert_eq!(sheet.cells["B3"].raw, "Cafe");
}

#[tokio::test]
async fn feed_crud_and_http_feed_run() {
    let Some(mut e) = setup().await else { return };
    let wb = e
        .svc
        .create_workbook(
            e.ws,
            e.me,
            CreateWorkbookInput {
                title: "Feeds".into(),
                ..Default::default()
            },
        )
        .await
        .expect("create")
        .workbook
        .id;

    assert!(matches!(
        e.svc
            .create_feed(e.ws, e.me, wb, CreateFeedInput::default())
            .await,
        Err(AppError::Invalid { .. })
    ));
    let http_ws: Uuid = sqlx::query_scalar(
        "INSERT INTO http_workspaces (workspace_id, user_id, name) VALUES ($1, $2, 'API') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .fetch_one(e.pool())
    .await
    .expect("http workspace");
    let request_id: Uuid = sqlx::query_scalar(
        "INSERT INTO http_requests (http_workspace_id, name, method, url) VALUES ($1, 'List', 'GET', 'https://example.com') RETURNING id",
    )
    .bind(http_ws)
    .fetch_one(e.pool())
    .await
    .expect("http request");
    let feed = e
        .svc
        .create_feed(
            e.ws,
            e.me,
            wb,
            CreateFeedInput {
                name: "Bank API".into(),
                kind: "HTTP_REQUEST".into(),
                http_request_id: Some(request_id),
                json_path: " data.items ".into(),
                dedup_columns: vec!["id".into(), "ID".into()],
                ..Default::default()
            },
        )
        .await
        .expect("feed");
    assert_eq!(feed.kind, "http_request");
    assert_eq!(feed.sheet_name, "Bank API");
    assert_eq!(feed.json_path, "data.items");
    assert_eq!(feed.dedup_columns, vec!["id"]);
    assert!(feed.category_rules.is_empty());

    // Without a runner, running is a conflict.
    assert!(matches!(
        e.svc.run_http_feed(e.ws, e.me, wb, feed.id).await,
        Err(AppError::Conflict { .. })
    ));

    struct Runner(HttpExecution);
    impl SavedRequestRunner for Runner {
        fn run_saved_request<'a>(
            &'a self,
            _ws: Uuid,
            _user: Uuid,
            _request_id: Uuid,
        ) -> BoxFuture<'a, Result<HttpExecution, AppError>> {
            Box::pin(async move { Ok(self.0.clone()) })
        }
    }
    let ok_body =
        r#"{"data":{"items":[{"id":1,"desc":"A","amount":-2.5},{"id":2,"desc":"B","amount":4}]}}"#;
    e.svc.http_client = Some(Arc::new(Runner(HttpExecution {
        response_body: ok_body.into(),
        status_code: 200,
        ..Default::default()
    })));
    let run = e
        .svc
        .run_http_feed(e.ws, e.me, wb, feed.id)
        .await
        .expect("run");
    assert_eq!(run.import.rows_imported, 2);
    assert_eq!(run.feed.last_status, "ok");
    assert_eq!(run.feed.rows_imported, 2);
    assert!(run.feed.last_run_at.is_some());
    // A second run dedups on id.
    let run = e
        .svc
        .run_http_feed(e.ws, e.me, wb, feed.id)
        .await
        .expect("rerun");
    assert_eq!(run.import.rows_skipped_dup, 2);
    assert_eq!(run.feed.rows_imported, 2);

    // A failing request is recorded on the feed and returned.
    e.svc.http_client = Some(Arc::new(Runner(HttpExecution {
        status_code: 503,
        ..Default::default()
    })));
    let err = e
        .svc
        .run_http_feed(e.ws, e.me, wb, feed.id)
        .await
        .expect_err("503");
    assert!(matches!(err, AppError::Conflict { .. }), "{err:?}");
    let feeds = e.svc.list_feeds(e.ws, e.me, wb).await.expect("list");
    assert_eq!(feeds.len(), 1);
    assert_eq!(feeds[0].last_status, "error");
    assert_eq!(feeds[0].last_error, "HTTP request returned status 503");

    let upd = e
        .svc
        .update_feed(
            e.ws,
            e.me,
            wb,
            feed.id,
            UpdateFeedInput {
                name: Some("Renamed".into()),
                clear_http_request: true,
                schedule_minutes: Some(30),
                category_rules: Some(smart_rules()),
                ..Default::default()
            },
        )
        .await
        .expect("update");
    assert_eq!(upd.name, "Renamed");
    assert!(upd.http_request_id.is_none());
    assert_eq!(upd.schedule_minutes, 30);
    assert_eq!(upd.category_rules.len(), 2);
    assert!(matches!(
        e.svc
            .update_feed(
                e.ws,
                e.me,
                wb,
                feed.id,
                UpdateFeedInput {
                    schedule_minutes: Some(-1),
                    ..Default::default()
                }
            )
            .await,
        Err(AppError::Invalid { .. })
    ));
    assert!(matches!(
        e.svc.run_http_feed(e.ws, e.me, wb, feed.id).await,
        Err(AppError::Invalid { .. })
    ));

    e.svc
        .delete_feed(e.ws, e.me, wb, feed.id)
        .await
        .expect("delete");
    assert!(matches!(
        e.svc.delete_feed(e.ws, e.me, wb, feed.id).await,
        Err(AppError::NotFound)
    ));
    assert!(matches!(
        e.svc
            .update_feed(e.ws, e.me, wb, feed.id, UpdateFeedInput::default())
            .await,
        Err(AppError::NotFound)
    ));
}
