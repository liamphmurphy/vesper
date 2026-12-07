//! Pure Rust port of `MarkdownTableExport.swift`:
//! status-pill detection, GFM Markdown / RFC 4180 CSV / plain-text export,
//! and responsive table column width resolution.

use serde::{Deserialize, Serialize};

use crate::domains::knowledge::editor::markdown_source::{
    CITE_SCHEME, WIKI_LINK_SCHEME, percent_decode,
};
use crate::markdown::{MdAlignment, MdInline, MdTable};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CellStatus {
    Yes,
    Partial,
    No,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitStatusResult {
    pub status: CellStatus,
    pub remainder: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExportAlignment {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ExportInline {
    Text {
        value: String,
    },
    Emphasis {
        children: Vec<ExportInline>,
    },
    Strong {
        children: Vec<ExportInline>,
    },
    Strikethrough {
        children: Vec<ExportInline>,
    },
    Code {
        value: String,
    },
    Math {
        value: String,
    },
    Html {
        value: String,
    },
    Link {
        url: String,
        title: Option<String>,
        children: Vec<ExportInline>,
    },
    Image {
        url: String,
        alt: String,
        title: Option<String>,
    },
    LineBreak,
    FootnoteReference {
        number: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportTable {
    pub alignments: Vec<Option<ExportAlignment>>,
    pub header: Vec<Vec<ExportInline>>,
    pub rows: Vec<Vec<Vec<ExportInline>>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColumnWidthsState {
    pub natural: Vec<f64>,
    pub minimum: Vec<f64>,
}

const STATUS_MARKERS: &[(&str, CellStatus)] = &[
    ("✅", CellStatus::Yes),
    ("✔️", CellStatus::Yes),
    ("✔", CellStatus::Yes),
    ("☑️", CellStatus::Yes),
    ("🟢", CellStatus::Yes),
    ("⚠️", CellStatus::Partial),
    ("⚠", CellStatus::Partial),
    ("🟡", CellStatus::Partial),
    ("🟠", CellStatus::Partial),
    ("❌", CellStatus::No),
    ("✖️", CellStatus::No),
    ("✖", CellStatus::No),
    ("⛔", CellStatus::No),
    ("🚫", CellStatus::No),
    ("🔴", CellStatus::No),
];

pub fn split_status(first_text: &str) -> Option<SplitStatusResult> {
    let trimmed = first_text.trim_start();
    for &(marker, status) in STATUS_MARKERS {
        if let Some(rest) = trimmed.strip_prefix(marker) {
            return Some(SplitStatusResult {
                status,
                remainder: rest.trim_start().to_string(),
            });
        }
    }
    None
}

pub fn column_count(table: &ExportTable) -> usize {
    let max_row = table.rows.iter().map(Vec::len).max().unwrap_or(0);
    table.header.len().max(max_row)
}

pub fn plain_text(inlines: &[ExportInline]) -> String {
    let mut out = String::new();
    for inline in inlines {
        match inline {
            ExportInline::Text { value }
            | ExportInline::Code { value }
            | ExportInline::Math { value }
            | ExportInline::Html { value } => out.push_str(value),
            ExportInline::Emphasis { children }
            | ExportInline::Strong { children }
            | ExportInline::Strikethrough { children }
            | ExportInline::Link { children, .. } => out.push_str(&plain_text(children)),
            ExportInline::Image { alt, .. } => out.push_str(alt),
            ExportInline::LineBreak => out.push(' '),
            ExportInline::FootnoteReference { number } => out.push_str(&format!("[{number}]")),
        }
    }
    out
}

fn markdown_inline(inlines: &[ExportInline]) -> String {
    let mut out = String::new();
    for inline in inlines {
        match inline {
            ExportInline::Text { value } => out.push_str(&value.replace('\n', " ")),
            ExportInline::Emphasis { children } => {
                out.push('*');
                out.push_str(&markdown_inline(children));
                out.push('*');
            }
            ExportInline::Strong { children } => {
                out.push_str("**");
                out.push_str(&markdown_inline(children));
                out.push_str("**");
            }
            ExportInline::Strikethrough { children } => {
                out.push_str("~~");
                out.push_str(&markdown_inline(children));
                out.push_str("~~");
            }
            ExportInline::Code { value } => {
                out.push('`');
                out.push_str(value);
                out.push('`');
            }
            ExportInline::Math { value } => {
                out.push_str("$$");
                out.push_str(value);
                out.push_str("$$");
            }
            ExportInline::Html { value } => out.push_str(value),
            ExportInline::Image { url, alt, .. } => {
                out.push_str(&format!("![{alt}]({url})"));
            }
            ExportInline::LineBreak => out.push_str("<br>"),
            ExportInline::FootnoteReference { number } => {
                out.push_str(&format!("[^{number}]"));
            }
            ExportInline::Link { url, children, .. } => {
                if let Some(rest) = url.strip_prefix(CITE_SCHEME) {
                    out.push_str(&format!("[{rest}]"));
                } else if let Some(rest) = url.strip_prefix(WIKI_LINK_SCHEME) {
                    let decoded = percent_decode(rest).unwrap_or_else(|| markdown_inline(children));
                    out.push_str(&format!("[[{decoded}]]"));
                } else {
                    out.push_str(&format!("[{}]({url})", markdown_inline(children)));
                }
            }
        }
    }
    out
}

pub fn export_markdown(table: &ExportTable) -> String {
    let columns = column_count(table);
    if columns == 0 {
        return String::new();
    }
    let format_row = |cells: &[Vec<ExportInline>]| -> String {
        let parts: Vec<String> = (0..columns)
            .map(|col| {
                if col < cells.len() {
                    markdown_inline(&cells[col]).replace('|', "\\|")
                } else {
                    String::new()
                }
            })
            .collect();
        format!("| {} |", parts.join(" | "))
    };
    let rule: Vec<&str> = (0..columns)
        .map(|col| match table.alignments.get(col).copied().flatten() {
            Some(ExportAlignment::Left) => ":---",
            Some(ExportAlignment::Center) => ":---:",
            Some(ExportAlignment::Right) => "---:",
            None => "---",
        })
        .collect();

    let mut lines = Vec::with_capacity(2 + table.rows.len());
    lines.push(format_row(&table.header));
    lines.push(format!("| {} |", rule.join(" | ")));
    for row in &table.rows {
        lines.push(format_row(row));
    }
    lines.join("\n")
}

pub fn export_csv(table: &ExportTable) -> String {
    let columns = column_count(table);
    if columns == 0 {
        return String::new();
    }
    let field = |text: String| -> String {
        if text.chars().any(|c| matches!(c, ',' | '"' | '\n' | '\r')) {
            format!("\"{}\"", text.replace('"', "\"\""))
        } else {
            text
        }
    };
    let mut all_rows = Vec::with_capacity(1 + table.rows.len());
    all_rows.push(&table.header);
    for row in &table.rows {
        all_rows.push(row);
    }
    let lines: Vec<String> = all_rows
        .into_iter()
        .map(|cells| {
            let parts: Vec<String> = (0..columns)
                .map(|col| {
                    if col < cells.len() {
                        field(plain_text(&cells[col]))
                    } else {
                        String::new()
                    }
                })
                .collect();
            parts.join(",")
        })
        .collect();
    format!("{}\r\n", lines.join("\r\n"))
}

pub fn column_widths_init(
    ideal_widths: &[f64],
    min_bound: f64,
    max_bound: f64,
    comfortable: f64,
) -> ColumnWidthsState {
    let natural: Vec<f64> = ideal_widths
        .iter()
        .map(|&w| w.max(min_bound).min(max_bound))
        .collect();
    let minimum: Vec<f64> = natural.iter().map(|&w| w.min(comfortable)).collect();
    ColumnWidthsState { natural, minimum }
}

pub fn column_widths_resolve(natural: &[f64], minimum: &[f64], available: Option<f64>) -> Vec<f64> {
    let Some(available) = available.filter(|v| v.is_finite()) else {
        return natural.to_vec();
    };
    let natural_total: f64 = natural.iter().sum();
    if available >= natural_total {
        if natural_total <= 0.0 {
            return natural.to_vec();
        }
        return natural
            .iter()
            .map(|&w| w + (w / natural_total) * (available - natural_total))
            .collect();
    }
    let minimum_total: f64 = minimum.iter().sum();
    let slack: Vec<f64> = natural
        .iter()
        .zip(minimum.iter())
        .map(|(&n, &m)| n - m)
        .collect();
    let slack_total: f64 = slack.iter().sum();
    if available <= minimum_total || slack_total <= 0.0 {
        return minimum.to_vec();
    }
    let deficit = natural_total - available;
    natural
        .iter()
        .zip(slack.iter())
        .map(|(&n, &s)| n - deficit * (s / slack_total))
        .collect()
}

// MARK: - UniFFI Exports

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, uniffi::Enum)]
pub enum KeTableCellStatus {
    Yes,
    Partial,
    No,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KeSplitStatusResult {
    pub status: KeTableCellStatus,
    pub remainder: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KeTableColumnWidths {
    pub natural: Vec<f64>,
    pub minimum: Vec<f64>,
}

fn md_inline_to_export(inline: MdInline) -> ExportInline {
    match inline {
        MdInline::Text { text } => ExportInline::Text { value: text },
        MdInline::Emphasis { children } => ExportInline::Emphasis {
            children: children.into_iter().map(md_inline_to_export).collect(),
        },
        MdInline::Strong { children } => ExportInline::Strong {
            children: children.into_iter().map(md_inline_to_export).collect(),
        },
        MdInline::Strikethrough { children } => ExportInline::Strikethrough {
            children: children.into_iter().map(md_inline_to_export).collect(),
        },
        MdInline::Code { code } => ExportInline::Code { value: code },
        MdInline::Math { tex } => ExportInline::Math { value: tex },
        MdInline::Html { html } => ExportInline::Html { value: html },
        MdInline::Link {
            url,
            title,
            children,
        } => ExportInline::Link {
            url,
            title,
            children: children.into_iter().map(md_inline_to_export).collect(),
        },
        MdInline::Image { url, alt, title } => ExportInline::Image { url, alt, title },
        MdInline::LineBreak => ExportInline::LineBreak,
        MdInline::FootnoteReference { number } => ExportInline::FootnoteReference { number },
    }
}

fn md_table_to_export(table: MdTable) -> ExportTable {
    ExportTable {
        alignments: table
            .alignments
            .into_iter()
            .map(|a| {
                a.map(|al| match al {
                    MdAlignment::Left => ExportAlignment::Left,
                    MdAlignment::Center => ExportAlignment::Center,
                    MdAlignment::Right => ExportAlignment::Right,
                })
            })
            .collect(),
        header: table
            .header
            .into_iter()
            .map(|cell| cell.into_iter().map(md_inline_to_export).collect())
            .collect(),
        rows: table
            .rows
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .map(|cell| cell.into_iter().map(md_inline_to_export).collect())
                    .collect()
            })
            .collect(),
    }
}

#[uniffi::export]
pub fn ke_markdown_table_export_split_status(first_text: String) -> Option<KeSplitStatusResult> {
    split_status(&first_text).map(|r| KeSplitStatusResult {
        status: match r.status {
            CellStatus::Yes => KeTableCellStatus::Yes,
            CellStatus::Partial => KeTableCellStatus::Partial,
            CellStatus::No => KeTableCellStatus::No,
        },
        remainder: r.remainder,
    })
}

#[uniffi::export]
pub fn ke_markdown_table_export_markdown(table: MdTable) -> String {
    export_markdown(&md_table_to_export(table))
}

#[uniffi::export]
pub fn ke_markdown_table_export_csv(table: MdTable) -> String {
    export_csv(&md_table_to_export(table))
}

#[uniffi::export]
pub fn ke_markdown_table_export_plain_text(inlines: Vec<MdInline>) -> String {
    let converted: Vec<_> = inlines.into_iter().map(md_inline_to_export).collect();
    plain_text(&converted)
}

#[uniffi::export]
pub fn ke_markdown_table_export_column_count(table: MdTable) -> i64 {
    column_count(&md_table_to_export(table)) as i64
}

#[uniffi::export]
pub fn ke_markdown_table_export_column_widths_init(
    ideal_widths: Vec<f64>,
    min_bound: f64,
    max_bound: f64,
    comfortable: f64,
) -> KeTableColumnWidths {
    let w = column_widths_init(&ideal_widths, min_bound, max_bound, comfortable);
    KeTableColumnWidths {
        natural: w.natural,
        minimum: w.minimum,
    }
}

#[uniffi::export]
pub fn ke_markdown_table_export_column_widths_resolve(
    natural: Vec<f64>,
    minimum: Vec<f64>,
    available: Option<f64>,
) -> Vec<f64> {
    column_widths_resolve(&natural, &minimum, available)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_markers_and_exports() {
        let split = split_status("✅ Full import, ").unwrap();
        assert_eq!(split.status, CellStatus::Yes);
        assert_eq!(split.remainder, "Full import, ");
        assert!(split_status("Mostly ✅").is_none());

        let table = ExportTable {
            alignments: vec![Some(ExportAlignment::Left), Some(ExportAlignment::Right)],
            header: vec![
                vec![ExportInline::Text {
                    value: "Name".into(),
                }],
                vec![ExportInline::Text {
                    value: "Count".into(),
                }],
            ],
            rows: vec![vec![
                vec![
                    ExportInline::Strong {
                        children: vec![ExportInline::Text { value: "a".into() }],
                    },
                    ExportInline::Text {
                        value: " | b".into(),
                    },
                ],
                vec![ExportInline::Code { value: "x".into() }],
            ]],
        };
        assert_eq!(
            export_markdown(&table),
            "| Name | Count |\n| :--- | ---: |\n| **a** \\| b | `x` |"
        );
        assert_eq!(export_csv(&table), "Name,Count\r\na | b,x\r\n");
    }

    #[test]
    fn column_widths_grow_and_shrink() {
        let state = column_widths_init(&[50.0, 200.0, 900.0], 88.0, 344.0, 180.0);
        assert_eq!(state.natural, vec![88.0, 200.0, 344.0]);
        assert_eq!(state.minimum, vec![88.0, 180.0, 180.0]);
        let grown = column_widths_resolve(&state.natural, &state.minimum, Some(1264.0));
        assert!((grown.iter().sum::<f64>() - 1264.0).abs() < 0.001);
        let shrunk = column_widths_resolve(&state.natural, &state.minimum, Some(500.0));
        assert!((shrunk.iter().sum::<f64>() - 500.0).abs() < 0.001);
        assert_eq!(shrunk[0], 88.0);
        assert_eq!(
            column_widths_resolve(&state.natural, &state.minimum, Some(300.0)),
            state.minimum
        );
    }
}
