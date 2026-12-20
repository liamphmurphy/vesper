//! Locate completed rows in an open fence. The ordinary block parser still
//! validates every preview. Never complete a string, a number or a partial row.

const MAX_PREVIEW_BYTES: usize = 64 * 1024;

/// Return the longest usable JSON prefix and the enclosing delimiters it
/// needs. Data may be a top-level array or an array property of an object.
/// Returning borrowed slices lets renderers cache by completed data, even
/// while more tokens arrive. Large blocks keep their first rows until closed.
pub fn preview_source(raw: &str) -> Option<(&str, &'static str)> {
    let mut stack = Vec::new();
    let mut quoted = false;
    let mut escaped = false;
    let mut last = None;
    for (i, byte) in raw.bytes().take(MAX_PREVIEW_BYTES).enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match byte {
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            _ if quoted => {}
            b'[' | b'{' if stack.len() < 128 => stack.push(byte),
            b']' | b'}' => {
                if !matches!((stack.pop(), byte), (Some(b'['), b']') | (Some(b'{'), b'}')) {
                    break;
                }
                let suffix = match stack.as_slice() {
                    [] => return Some((&raw[..=i], "")),
                    [b'['] => "]",
                    [b'{', b'['] => "]}",
                    [b'{'] => "}",
                    _ => continue,
                };
                last = Some((&raw[..=i], suffix));
            }
            b'[' | b'{' => break,
            _ if stack.is_empty() && !byte.is_ascii_whitespace() => break,
            _ => {}
        }
    }
    last
}

/// Only hand complete, newline-terminated records to the line-based CSV parser.
/// Bound the column count before it allocates cells for every row.
pub fn preview_csv_source(raw: &str) -> Option<&str> {
    let raw = raw[..raw.floor_char_boundary(MAX_PREVIEW_BYTES.min(raw.len()))].trim_start();
    if raw.starts_with(['[', '{']) {
        return None;
    }
    let (lines, _) = raw.rsplit_once('\n')?;
    let (header, _) = lines.split_once('\n')?;
    if header.matches(',').count() >= 24
        || lines
            .lines()
            .any(|line| !line.matches('"').count().is_multiple_of(2))
    {
        return None;
    }
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{charts, comparisons, data};

    fn source(raw: &str) -> String {
        let (prefix, end) = preview_source(raw).unwrap();
        format!("{prefix}{end}")
    }

    #[test]
    fn complete_stat_does_not_consume_partial_row_or_nested_sparkline() {
        let body = r#"[{"label":"a \"quote\" ]}, 界","value":19,"sparkline":[8,12]},{"label":"next","value":233}]"#;
        let first = body.find("},{").unwrap();
        let second = body.rfind('}').unwrap();
        for (i, _) in body.char_indices() {
            let parsed = preview_source(&body[..i])
                .and_then(|(p, e)| charts::parse_rb_stats(format!("{p}{e}")).ok());
            let count = if i <= first {
                0
            } else if i <= second {
                1
            } else {
                2
            };
            assert_eq!(parsed.map_or(0, |s| s.items.len()), count, "at byte {i}");
        }
        assert_eq!(source(body), body);
    }

    #[test]
    fn gallery_uses_only_completed_entries_and_real_url_validation() {
        let response = r#"{"items":[{"image":"https://example.org/one.jpg","caption":"A }], B"},{"image":"javascript:bad"},{"image":"https://example.org/two"#;
        let gallery = crate::cards::parse_rb_gallery(source(response)).unwrap();
        assert_eq!(gallery.items.len(), 1);
        assert_eq!(gallery.items[0].caption.as_deref(), Some("A }], B"));
    }

    #[test]
    fn rows_keep_titles_units_and_complete_values() {
        let events = r#"{"title":"Years","unit":"year","events":[{"label":"A","at":1999},{"label":"B","at":20"#;
        let timeline = comparisons::parse_rb_timeline(source(events)).unwrap();
        assert_eq!(timeline.unit, "year");
        assert_eq!(timeline.items.len(), 1);
        let table = r#"{"columns":["Name","Rank"],"rows":[["A",1],["B",2"#;
        assert_eq!(
            data::parse_rb_data_table(source(table)).unwrap().rows.len(),
            1
        );
        let chart = r#"{"type":"line","categories":["A","B"],"series":[{"name":"Now","values":[5,8]},{"name":"Later","values":[2,3]"#;
        let graph = charts::parse_rb_chart(source(chart)).unwrap();
        assert_eq!(graph.series.len(), 1);
        assert_eq!(graph.series[0].values, vec![Some(5.), Some(8.)]);
    }

    #[test]
    fn malformed_rows_and_oversized_documents_stay_bounded() {
        assert!(preview_source(r#"[{"label":"unfinished","value":1"#).is_none());
        assert!(preview_source("[{]").is_none());
        assert!(charts::parse_rb_stats(source(r#"[{"label":"missing"},"#)).is_err());
        let huge = format!(
            r#"[{{"label":"complete","value":5}},{{"label":"{}","value":1}}]"#,
            "💡".repeat(MAX_PREVIEW_BYTES)
        );
        assert_eq!(
            charts::parse_rb_stats(source(&huge)).unwrap().items.len(),
            1
        );
    }

    #[test]
    fn csv_never_submits_partial_rows() {
        assert_eq!(preview_csv_source("A,B\nx,123"), None);
        assert_eq!(preview_csv_source("A,B\nx,123\ny,4"), Some("A,B\nx,123"));
        assert_eq!(preview_csv_source("A,B\nx,\"abc\n"), None);
        assert_eq!(preview_csv_source("{\n\"rows\":[\n"), None);
        let wide = format!("\n{}last\n1,2\n", "column,".repeat(24));
        assert_eq!(preview_csv_source(&wide), None);
    }
}
