//! Module root for `domains/personal/sheets`.
//! Exposes a single coarse JSON FFI entry point `pe_sheets_call` so UniFFI bindings stay compact.

pub mod data;
pub mod formula;
pub mod grid;
pub mod pivot;

/// Coarse JSON FFI entry point for all Personal Sheets operations:
/// A1 grid/selection/CSV helpers (`sheets.*`), Data Layer metadata & embed spec parsing (`data.*`),
/// range expansion & formula evaluation (`formula.*`), and client-side pivot aggregation (`pivot.*`).
#[uniffi::export]
pub fn pe_sheets_call(op: String, input_json: String) -> String {
    let result = if op.starts_with("sheets.") {
        grid::dispatch(&op, &input_json)
    } else if op.starts_with("data.") {
        data::dispatch(&op, &input_json)
    } else if op.starts_with("formula.") {
        formula::dispatch(&op, &input_json)
    } else if op.starts_with("pivot.") {
        pivot::dispatch(&op, &input_json)
    } else {
        Err(format!("unknown pe_sheets_call op: {op}"))
    };

    match result {
        Ok(json) => json,
        Err(err) => serde_json::json!({ "error": err }).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatcher_routes_every_namespace() {
        let col = pe_sheets_call(
            "sheets.column_label".to_string(),
            r#"{"index":26}"#.to_string(),
        );
        assert_eq!(col, r#"{"label":"AA"}"#);

        let meta = pe_sheets_call(
            "data.chart_type_meta".to_string(),
            r#"{"chartType":"waterfall"}"#.to_string(),
        );
        assert!(meta.contains("Waterfall"));

        let eval = pe_sheets_call(
            "formula.evaluate".to_string(),
            r#"{"formula":"=SUM(A1:A2)","cells":{"A1":10,"A2":15}}"#.to_string(),
        );
        assert!(eval.contains(r#""display":"25""#));

        let piv = pe_sheets_call(
            "pivot.compute".to_string(),
            r#"{"headers":["k","v"],"rows":[["x","4"],["x","6"]],"query":{"row_field":"k","value_field":"v","agg":"sum"}}"#.to_string(),
        );
        assert!(piv.contains(r#""grand_total":10.0"#));

        let unknown = pe_sheets_call("nope.op".to_string(), "{}".to_string());
        assert!(unknown.contains("error"));
    }
}
