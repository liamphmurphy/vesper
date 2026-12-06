use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    ParseBatch {
        files: Vec<FileInput>,
    },
    Grep {
        root: String,
        pattern: String,
        #[serde(default)]
        literal: bool,
        #[serde(default)]
        case_insensitive: bool,
        #[serde(default)]
        path_prefix: String,
        #[serde(default)]
        glob: String,
        #[serde(default)]
        max_hits: usize,
    },
    Ping,
}

#[derive(Debug, Deserialize)]
pub struct FileInput {
    pub path: String,
    pub content_b64: String,
}

#[derive(Debug, Serialize)]
pub struct ParseBatchResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub files: Vec<ParsedFile>,
}

#[derive(Debug, Serialize)]
pub struct GrepResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub hits: Vec<RawGrepHit>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Serialize)]
pub struct PingResponse {
    pub ok: bool,
    pub version: &'static str,
    pub languages: &'static [&'static str],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedFile {
    pub path: String,
    pub language: String,
    #[serde(default)]
    pub package: String,
    #[serde(default)]
    pub imports: Vec<String>,
    #[serde(default)]
    pub symbols: Vec<Symbol>,
    #[serde(default)]
    pub references: Vec<Reference>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Symbol {
    pub name: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub container: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc: String,
    pub file: String,
    pub line: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub end_line: usize,
    pub exported: bool,
    pub language: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub implements: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reference {
    pub symbol: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub container: String,
    pub file: String,
    pub line: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub caller: String,
    pub kind: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawGrepHit {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub text: String,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}
