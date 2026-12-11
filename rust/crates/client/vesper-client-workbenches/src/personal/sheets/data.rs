//! Portable Sheets Data Layer helpers (`data.*`): chart type metadata & Knowledge embed spec parsing.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeShChartTypeMeta {
    pub canonical: String,
    pub label: String,
    pub sf_symbol: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeShEmbedSpec {
    pub workbook_id: String,
    pub sheet: Option<String>,
    pub range: Option<String>,
    pub chart_id: Option<String>,
    pub title: Option<String>,
    pub height: Option<f64>,
}

#[uniffi::export]
pub fn pe_sh_chart_type_meta(chart_type: String) -> PeShChartTypeMeta {
    let (canonical, label, sf_symbol) = chart_type_meta(&chart_type);
    PeShChartTypeMeta {
        canonical: canonical.to_string(),
        label: label.to_string(),
        sf_symbol: sf_symbol.to_string(),
    }
}

#[uniffi::export]
pub fn pe_sh_parse_embed_spec(raw: String) -> Option<PeShEmbedSpec> {
    parse_embed_spec(&raw).map(|s| PeShEmbedSpec {
        workbook_id: s.workbook_id,
        sheet: s.sheet,
        range: s.range,
        chart_id: s.chart_id,
        title: s.title,
        height: s.height,
    })
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "data.chart_type_meta" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Req {
                chart_type: String,
            }
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct Res {
                canonical: &'static str,
                label: &'static str,
                sf_symbol: &'static str,
            }
            let req: Req = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let (canonical, label, sf_symbol) = chart_type_meta(&req.chart_type);
            serde_json::to_string(&Res {
                canonical,
                label,
                sf_symbol,
            })
            .map_err(|e| e.to_string())
        }
        "data.parse_embed_spec" => {
            #[derive(Deserialize)]
            struct Req {
                raw: String,
            }
            #[derive(Serialize)]
            struct Res {
                spec: Option<EmbedSpec>,
            }
            let req: Req = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&Res {
                spec: parse_embed_spec(&req.raw),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown data op: {op}")),
    }
}

/// Canonicalizes a chart type string and returns `(raw_value, display_label, sf_symbol)`.
pub fn chart_type_meta(raw: &str) -> (&'static str, &'static str, &'static str) {
    match raw.trim().to_ascii_lowercase().as_str() {
        "line" => ("line", "Line", "chart.xyaxis.line"),
        "stacked_bar" => ("stacked_bar", "Stacked Bar", "chart.bar.xaxis"),
        "area" => ("area", "Area", "waveform.path.ecg"),
        "waterfall" => ("waterfall", "Waterfall", "chart.bar.doc.horizontal"),
        "pie" => ("pie", "Pie / Donut", "chart.pie"),
        _ => ("bar", "Bar", "chart.bar"),
    }
}

/// Parsed specification for `sheet-range` and `sheet-chart` fenced blocks embedded inside Knowledge pages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbedSpec {
    pub workbook_id: String,
    pub sheet: Option<String>,
    pub range: Option<String>,
    pub chart_id: Option<String>,
    pub title: Option<String>,
    pub height: Option<f64>,
}

/// Parses a `sheet-range` / `sheet-chart` embed block from JSON or simple `key: value` YAML lines.
pub fn parse_embed_spec(raw: &str) -> Option<EmbedSpec> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1) Try JSON object first when block starts with `{`.
    if trimmed.starts_with('{')
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed)
    {
        return build_spec(&map);
    }

    // 2) Fallback: simple `key: value` YAML lines.
    let mut map: Map<String, Value> = Map::new();
    for raw_line in trimmed.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line == "---" {
            continue;
        }
        let Some(colon_idx) = line.find(':') else {
            continue;
        };
        let key = line.get(..colon_idx).unwrap_or("").trim();
        if key.is_empty() {
            continue;
        }
        let mut val = line.get(colon_idx + 1..).unwrap_or("").trim();

        // Strip inline comments outside quotes.
        if val.starts_with('"') || val.starts_with('\'') {
            let quote = val.as_bytes().first().copied().unwrap_or(b'"');
            if let Some(end_idx) = find_closing_quote(val, quote)
                && let Some(sliced) = val.get(..=end_idx)
            {
                val = sliced;
            }
        } else if let Some(hash_idx) = val.find(" #") {
            val = val.get(..hash_idx).unwrap_or("").trim();
        }

        let unquoted = unquote(val);
        if !unquoted.is_empty() {
            if key.eq_ignore_ascii_case("height")
                && let Ok(d) = unquoted.parse::<f64>()
                && d.is_finite()
                && let Some(num) = Number::from_f64(d)
            {
                map.insert(key.to_string(), Value::Number(num));
                continue;
            }
            map.insert(key.to_string(), Value::String(unquoted.to_string()));
        }
    }

    build_spec(&map)
}

fn find_closing_quote(val: &str, quote: u8) -> Option<usize> {
    let bytes = val.as_bytes();
    let mut i = 1;
    while let Some(&b) = bytes.get(i) {
        if b == b'\\' && quote == b'"' {
            i = i.saturating_add(2);
            continue;
        }
        if b == quote {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn unquote(s: &str) -> &str {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        return s.get(1..s.len() - 1).unwrap_or(s);
    }
    s
}

fn build_spec(map: &Map<String, Value>) -> Option<EmbedSpec> {
    let workbook_id = string_for(map, &["workbook_id", "workbookId", "workbook"])?;
    Some(EmbedSpec {
        workbook_id,
        sheet: string_for(map, &["sheet", "sheet_name", "sheetName"]),
        range: string_for(map, &["range", "range_a1", "rangeA1"]),
        chart_id: string_for(map, &["chart_id", "chartId", "chart"]),
        title: string_for(map, &["title"]),
        height: double_for(map, &["height"]),
    })
}

fn string_for(map: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    for &k in keys {
        for (dk, dv) in map {
            if dk.eq_ignore_ascii_case(k) {
                match dv {
                    Value::String(s) => {
                        let t = s.trim();
                        if !t.is_empty() {
                            return Some(t.to_string());
                        }
                    }
                    Value::Number(n) => return Some(n.to_string()),
                    _ => {}
                }
            }
        }
    }
    None
}

fn double_for(map: &Map<String, Value>, keys: &[&str]) -> Option<f64> {
    for &k in keys {
        for (dk, dv) in map {
            if dk.eq_ignore_ascii_case(k) {
                match dv {
                    Value::Number(n) => {
                        if let Some(d) = n.as_f64()
                            && d.is_finite()
                        {
                            return Some(d);
                        }
                    }
                    Value::String(s) => {
                        if let Ok(d) = s.trim().parse::<f64>()
                            && d.is_finite()
                        {
                            return Some(d);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chart_type_meta_covers_all_variants() {
        assert_eq!(
            chart_type_meta("line"),
            ("line", "Line", "chart.xyaxis.line")
        );
        assert_eq!(chart_type_meta("BAR"), ("bar", "Bar", "chart.bar"));
        assert_eq!(
            chart_type_meta(" stacked_bar "),
            ("stacked_bar", "Stacked Bar", "chart.bar.xaxis")
        );
        assert_eq!(
            chart_type_meta("area"),
            ("area", "Area", "waveform.path.ecg")
        );
        assert_eq!(
            chart_type_meta("waterfall"),
            ("waterfall", "Waterfall", "chart.bar.doc.horizontal")
        );
        assert_eq!(chart_type_meta("pie"), ("pie", "Pie / Donut", "chart.pie"));
        assert_eq!(chart_type_meta("unknown"), ("bar", "Bar", "chart.bar"));
    }

    #[test]
    fn parse_embed_spec_json_and_yaml() {
        let range_json = r#"{
            "workbook_id": "11111111-2222-3333-4444-555555555555",
            "sheet": "Budget",
            "range": "A1:D10",
            "title": "Q4 Budget Slice"
        }"#;
        let spec = parse_embed_spec(range_json).unwrap();
        assert_eq!(spec.workbook_id, "11111111-2222-3333-4444-555555555555");
        assert_eq!(spec.sheet.as_deref(), Some("Budget"));
        assert_eq!(spec.range.as_deref(), Some("A1:D10"));
        assert_eq!(spec.title.as_deref(), Some("Q4 Budget Slice"));

        let chart_json = r#"{
            "workbookId": "wb-99",
            "chartId": "ch-7",
            "title": "Burn Rate",
            "height": 280
        }"#;
        let spec = parse_embed_spec(chart_json).unwrap();
        assert_eq!(spec.workbook_id, "wb-99");
        assert_eq!(spec.chart_id.as_deref(), Some("ch-7"));
        assert_eq!(spec.height, Some(280.0));

        let yaml = r#"
# Embedded live range
workbook_id: wb-abc-123
sheet: "Transactions"
range: 'A1:E20' # top 20 rows
title: Recent Spend
height: 300
"#;
        let spec = parse_embed_spec(yaml).unwrap();
        assert_eq!(spec.workbook_id, "wb-abc-123");
        assert_eq!(spec.sheet.as_deref(), Some("Transactions"));
        assert_eq!(spec.range.as_deref(), Some("A1:E20"));
        assert_eq!(spec.title.as_deref(), Some("Recent Spend"));
        assert_eq!(spec.height, Some(300.0));

        assert!(parse_embed_spec("").is_none());
        assert!(parse_embed_spec("sheet: Budget\nrange: A1:B2").is_none());
    }

    #[test]
    fn dispatch_data_ops() {
        let meta = dispatch("data.chart_type_meta", r#"{"chartType":"pie"}"#).unwrap();
        assert!(meta.contains("Pie / Donut"));

        let spec = dispatch(
            "data.parse_embed_spec",
            r#"{"raw":"workbook_id: wb-1\nsheet: S1"}"#,
        )
        .unwrap();
        assert!(spec.contains("wb-1"));
    }
}
