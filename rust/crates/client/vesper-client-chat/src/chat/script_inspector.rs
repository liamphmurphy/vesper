//! Turn Inspector "Scripts" section logic: timing chart, parallelism, labels, and JSON result tree
//! (`ChatScriptInspectorLogic.swift`).

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatScriptTimingRow {
    pub id: i64,
    pub tool: String,
    pub start: f64,
    pub width: f64,
    pub duration_ms: Option<i64>,
    pub untrusted: bool,
    pub failed: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatScriptTimingChart {
    pub rows: Vec<CcChatScriptTimingRow>,
    pub total_ms: i64,
    pub mid_tick_ms: Option<i64>,
    pub peak_parallel: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatJsonScalarKind {
    String,
    Number,
    Bool,
    Null,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatJsonTreeContent {
    Container {
        summary: String,
        expanded: bool,
    },
    Scalar {
        text: String,
        kind: CcChatJsonScalarKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatJsonTreeRow {
    pub id: String,
    pub depth: i64,
    pub key: Option<String>,
    pub content: CcChatJsonTreeContent,
}

#[cfg(test)]
mod tests {}
