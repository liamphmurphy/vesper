//! Port of `formula_test.go`, plus focused cases for the evaluator.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::*;

pub(super) fn sheet(name: &str, cells: &[(&str, &str)]) -> Sheet {
    Sheet {
        id: name.to_lowercase(),
        name: name.to_string(),
        cells: cells
            .iter()
            .map(|(k, v)| {
                (
                    (*k).to_string(),
                    Cell {
                        raw: (*v).to_string(),
                        format: None,
                    },
                )
            })
            .collect::<BTreeMap<_, _>>(),
        ..Default::default()
    }
}

fn assert_num(ec: &EvaluatedCell, want: f64, tol: f64) {
    assert_eq!(
        ec.error, "",
        "cell {:?} returned error {}",
        ec.raw, ec.error
    );
    let got = ec
        .value
        .as_f64()
        .unwrap_or_else(|| panic!("cell {:?} value = {:?}", ec.raw, ec.value));
    assert!(
        (got - want).abs() <= tol,
        "cell {:?} = {got}, want {want}",
        ec.raw
    );
}

fn eval1(cells: &[(&str, &str)]) -> BTreeMap<String, EvaluatedCell> {
    let ev = evaluate_workbook(&[sheet("Sheet1", cells)]);
    ev.sheets[0].cells.clone()
}

#[test]
fn a1_helpers() {
    assert_eq!(col_to_index("A"), Some(1));
    assert_eq!(col_to_index("Z"), Some(26));
    assert_eq!(col_to_index("AA"), Some(27));
    assert_eq!(index_to_col(27), "AA");
    assert_eq!(parse_cell_ref("$AA$12"), Some((27, 12)));
    assert_eq!(normalize_cell_ref("$b$4").as_deref(), Some("B4"));
}

#[test]
fn arithmetic_and_operators() {
    let c = eval1(&[
        ("A1", "10"),
        ("A2", "3"),
        ("B1", "=A1 + A2 * 2"),
        ("B2", "=(A1 + A2) * 2"),
        ("B3", "=2^3 + 100 * 50%"),
        ("B4", "=-A1 + +A2"),
        ("B5", r#"="Hello " & "World""#),
        ("B6", "=A1 > A2"),
        ("B7", "=A1 <> 10"),
        ("B8", "=A1 != 5"),
        ("B9", "=A1 / 0"),
    ]);
    assert_num(&c["B1"], 16.0, 1e-9);
    assert_num(&c["B2"], 26.0, 1e-9);
    assert_num(&c["B3"], 58.0, 1e-9);
    assert_num(&c["B4"], -7.0, 1e-9);
    assert_eq!(c["B5"].value, json!("Hello World"));
    assert_eq!(c["B5"].display, "Hello World");
    assert_eq!(c["B6"].value, json!(true));
    assert_eq!(c["B6"].display, "TRUE");
    assert_eq!(c["B7"].value, json!(false));
    assert_eq!(c["B7"].display, "FALSE");
    assert_eq!(c["B8"].value, json!(true));
    assert_eq!(c["B9"].error, ERR_DIV_ZERO);
    assert_eq!(c["B9"].display, ERR_DIV_ZERO);
}

#[test]
fn cross_sheet_refs_and_ranges() {
    let wb = [
        sheet(
            "Summary",
            &[
                ("A1", "=SUM('Monthly Budget'!B2:B4)"),
                ("A2", "=Sheet2!A1 * 2"),
                ("A3", "=AVERAGE('Monthly Budget'!B2:B4)"),
                ("A4", "=MissingSheet!A1"),
            ],
        ),
        sheet(
            "Monthly Budget",
            &[
                ("A1", "Category"),
                ("B1", "Amount"),
                ("A2", "Rent"),
                ("B2", "$2,000"),
                ("A3", "Food"),
                ("B3", "600"),
                ("A4", "Utilities"),
                ("B4", "400"),
            ],
        ),
        sheet("Sheet2", &[("A1", "21")]),
    ];
    let ev = evaluate_workbook(&wb);
    let c = &ev.sheets[0].cells;
    assert_num(&c["A1"], 3000.0, 1e-9);
    assert_num(&c["A2"], 42.0, 1e-9);
    assert_num(&c["A3"], 1000.0, 1e-9);
    assert_eq!(c["A4"].error, ERR_REF);
}

#[test]
fn financial_functions() {
    let c = eval1(&[
        ("A1", "-1000"),
        ("A2", "300"),
        ("A3", "400"),
        ("A4", "500"),
        ("B1", "=PMT(0.06/12, 360, 100000)"),
        ("B2", "=FV(0.06/12, 12, -100)"),
        ("B3", "=PV(0.06/12, 360, B1)"),
        ("B4", "=NPV(0.1, A2:A4)"),
        ("B5", "=IRR(A1:A4)"),
    ]);
    assert_num(&c["B1"], -599.550525, 1e-4);
    assert_num(&c["B2"], 1233.556237, 1e-4);
    assert_num(&c["B3"], 100_000.0, 1e-2);
    assert_num(&c["B4"], 978.96318557, 1e-4);
    assert_num(&c["B5"], 0.08896339, 1e-4);
}

#[test]
fn lookup_functions() {
    let c = eval1(&[
        ("A1", "SKU-1"),
        ("B1", "Widget"),
        ("C1", "19.99"),
        ("A2", "SKU-2"),
        ("B2", "Gadget"),
        ("C2", "49.50"),
        ("A3", "SKU-3"),
        ("B3", "Gizmo"),
        ("C3", "99.00"),
        ("E1", r#"=VLOOKUP("SKU-2", A1:C3, 3, FALSE)"#),
        ("E2", r#"=VLOOKUP("SKU-9", A1:C3, 2, FALSE)"#),
        ("E3", r#"=INDEX(C1:C3, MATCH("Gizmo", B1:B3, 0))"#),
        ("E4", r#"=XLOOKUP("Gadget", B1:B3, C1:C3, "Not Found")"#),
        ("E5", r#"=XLOOKUP("Unknown", B1:B3, C1:C3, "Not Found")"#),
    ]);
    assert_num(&c["E1"], 49.5, 1e-9);
    assert_eq!(c["E2"].error, ERR_NA);
    assert_num(&c["E3"], 99.0, 1e-9);
    assert_num(&c["E4"], 49.5, 1e-9);
    assert_eq!(c["E5"].value, json!("Not Found"));
}

#[test]
fn sumif_countif_stats_and_logic() {
    let c = eval1(&[
        ("A1", "North"),
        ("B1", "100"),
        ("A2", "South"),
        ("B2", "250"),
        ("A3", "North"),
        ("B3", "150"),
        ("A4", "East"),
        ("B4", "300"),
        ("A5", "North"),
        ("B5", "50"),
        ("D1", r#"=SUMIF(A1:A5, "North", B1:B5)"#),
        ("D2", r#"=COUNTIF(A1:A5, "North")"#),
        ("D3", r#"=COUNTIF(B1:B5, ">=150")"#),
        ("D4", "=MEDIAN(B1:B5)"),
        ("D5", "=STDEV(B1:B5)"),
        ("D6", r#"=IF(B1=100, "ok", 1/0)"#),
        ("D7", "=IFERROR(1/0, 42)"),
        ("D8", r#"=IFS(B1<50, "low", B1<200, "mid", TRUE, "high")"#),
        ("D9", "=AND(B1>0, OR(B2=250, FALSE), NOT(FALSE))"),
    ]);
    assert_num(&c["D1"], 300.0, 1e-9);
    assert_num(&c["D2"], 3.0, 1e-9);
    assert_num(&c["D3"], 3.0, 1e-9);
    assert_num(&c["D4"], 150.0, 1e-9);
    assert_num(&c["D5"], 103.6822067666, 1e-4);
    assert_eq!(c["D6"].value, json!("ok"));
    assert_num(&c["D7"], 42.0, 1e-9);
    assert_eq!(c["D8"].value, json!("mid"));
    assert_eq!(c["D9"].value, json!(true));
}

#[test]
fn cycle_detection_and_errors() {
    let c = eval1(&[
        ("A1", "=B1 + 1"),
        ("B1", "=C1 + 1"),
        ("C1", "=A1 + 1"),
        ("D1", "=D1"),
        ("E1", "=UNKNOWNFUNC(1, 2)"),
        ("F1", r#"="abc" + 1"#),
    ]);
    for r in ["A1", "B1", "C1", "D1"] {
        assert_eq!(c[r].error, ERR_CIRC, "{r}");
    }
    assert_eq!(c["E1"].error, ERR_NAME);
    assert_eq!(c["F1"].error, ERR_VALUE);
}

#[test]
fn display_formatting_and_text_functions() {
    let fmt = |kind: &str| CellFormat {
        kind: kind.into(),
        ..Default::default()
    };
    assert_eq!(
        format_value(&json!(1234.56), Some(&fmt("currency"))),
        "$1,234.56"
    );
    let eur = CellFormat {
        kind: "currency".into(),
        currency: "EUR".into(),
        decimals: Some(2),
        ..Default::default()
    };
    assert_eq!(format_value(&json!(-1234.5), Some(&eur)), "-€1,234.50");
    assert_eq!(format_value(&json!(0.125), Some(&fmt("percent"))), "12.5%");
    let num = CellFormat {
        kind: "number".into(),
        decimals: Some(1),
        ..Default::default()
    };
    assert_eq!(
        format_value(&json!(1_234_567.89), Some(&num)),
        "1,234,567.9"
    );
    assert_eq!(format_value(&json!(true), None), "TRUE");

    let value = |f: &str| evaluate_formula(&[], "Sheet1", f).value;
    assert_eq!(
        value(r#"=UPPER(TRIM("  hello   world  "))"#),
        json!("HELLO WORLD")
    );
    assert_eq!(value(r#"=TEXT(1234.5, "$#,##0.00")"#), json!("$1,234.50"));
    assert_eq!(value(r#"=MID("VesperSheets", 7, 6)"#), json!("Sheets"));
    match value("=TODAY()") {
        Value::String(s) => assert!(s.len() == 10 && s.contains('-'), "TODAY() = {s}"),
        other => panic!("TODAY() = {other:?}"),
    }
}

#[test]
fn csv_round_trip() {
    let input = "Item,Qty,Price,Total\nApples,4,1.5,=B2*C2\nBananas,10,0.75,=B3*C3\n";
    let sh = import_csv("Groceries", input).expect("import");
    assert_eq!(sh.name, "Groceries");
    let ev = evaluate_workbook(&[sh]);
    assert_num(&ev.sheets[0].cells["D2"], 6.0, 1e-9);
    assert_num(&ev.sheets[0].cells["D3"], 7.5, 1e-9);
    assert_eq!(
        export_csv(&ev.sheets[0]),
        "Item,Qty,Price,Total\nApples,4,1.5,6\nBananas,10,0.75,7.5\n"
    );
}

// --- Extra evaluator coverage (Go's suite is thin here) ---

#[test]
fn text_functions_work_on_runes() {
    let v = |f: &str| evaluate_formula(&[], "Sheet1", f).value;
    assert_eq!(v(r#"=LEFT("héllo", 2)"#), json!("hé"));
    assert_eq!(v(r#"=RIGHT("héllo", 3)"#), json!("llo"));
    assert_eq!(v(r#"=LEN("héllo")"#), json!(5));
    assert_eq!(v(r#"=MID("abc", 10, 2)"#), json!(""));
    assert_eq!(v(r#"=CONCAT("a", 1, TRUE)"#), json!("a1TRUE"));
    assert_eq!(v(r#"=LEFT("abc", -1)"#), Value::Null);
}

#[test]
fn criteria_support_wildcards_and_operators() {
    let c = eval1(&[
        ("A1", "apple"),
        ("A2", "apricot"),
        ("A3", "banana"),
        ("B1", "1"),
        ("B2", "2"),
        ("B3", "3"),
        ("C1", r#"=COUNTIF(A1:A3, "ap*")"#),
        ("C2", r#"=SUMIF(B1:B3, "<>2")"#),
        ("C3", r#"=COUNTIF(A1:A3, "=banana")"#),
        ("C4", "=COUNTA(A1:B5)"),
        ("C5", r#"=MATCH("b*", A1:A3, 0)"#),
    ]);
    assert_num(&c["C1"], 2.0, 0.0);
    assert_num(&c["C2"], 4.0, 0.0);
    assert_num(&c["C3"], 1.0, 0.0);
    assert_num(&c["C4"], 6.0, 0.0);
    assert_num(&c["C5"], 3.0, 0.0);
}

#[test]
fn literals_imply_display_formats() {
    let c = eval1(&[
        ("A1", "12.5%"),
        ("A2", "-$1,234.5"),
        ("A3", "'123"),
        ("A4", "1,2"),
    ]);
    assert_eq!(c["A1"].display, "12.5%");
    assert_eq!(c["A2"].display, "-$1,234.50");
    assert_eq!(c["A3"].value, json!("123"));
    assert_eq!(c["A4"].value, json!("1,2"));
}

#[test]
fn parse_errors_and_limits() {
    let c = eval1(&[
        ("A1", "=1 +"),
        ("A2", "=SUM(1,"),
        ("A3", "=NOSUCH"),
        ("A4", "=2^3^2"),
        ("A5", "=1e999"),
    ]);
    assert_eq!(c["A1"].error, ERR_VALUE);
    assert_eq!(c["A2"].error, ERR_VALUE);
    assert_eq!(c["A3"].error, ERR_NAME);
    assert_num(&c["A4"], 512.0, 0.0);
    assert_eq!(c["A5"].error, ERR_VALUE);
    let deep = format!("={}1{}", "(".repeat(5000), ")".repeat(5000));
    assert_eq!(eval1(&[("A1", &deep)])["A1"].error, ERR_VALUE);
}

#[test]
fn huge_ranges_are_refused() {
    let c = eval1(&[("A1", "=SUM(A1:XFD1048576)")]);
    assert_eq!(c["A1"].error, ERR_VALUE);
}

#[test]
fn date_format_and_serial_dates() {
    let date = CellFormat {
        kind: "date".into(),
        ..Default::default()
    };
    assert_eq!(format_value(&json!(45000), Some(&date)), "2023-03-15");
    assert_eq!(
        format_value(&json!("03/15/2023"), Some(&date)),
        "2023-03-15"
    );
    assert_eq!(
        evaluate_formula(&[], "S", r#"=TEXT("2023-03-15", "dd/mm/yyyy")"#).value,
        json!("15/03/2023")
    );
}
