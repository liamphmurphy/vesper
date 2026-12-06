use std::path::Path;

use crate::protocol::ParsedFile;
use crate::{lang_go, lang_kotlin, lang_python, lang_rust, lang_swift, lang_ts};

pub const SUPPORTED_LANGUAGES: &[&str] = &["go", "swift", "ts", "js", "kotlin", "python", "rust"];

pub fn parse_file(rel_path: &str, content: &[u8]) -> ParsedFile {
    let ext = Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let text = String::from_utf8_lossy(content);
    let normalized = text.replace("\r\n", "\n");

    match ext.as_str() {
        "go" => lang_go::parse(rel_path, &normalized),
        "swift" => lang_swift::parse(rel_path, &normalized),
        "ts" => lang_ts::parse(rel_path, "ts", false, &normalized),
        "tsx" => lang_ts::parse(rel_path, "ts", true, &normalized),
        "js" | "jsx" => lang_ts::parse(rel_path, "js", true, &normalized),
        "kt" | "kts" => lang_kotlin::parse(rel_path, &normalized),
        "py" => lang_python::parse(rel_path, &normalized),
        "rs" => lang_rust::parse(rel_path, &normalized),
        _ => ParsedFile {
            path: rel_path.to_string(),
            language: String::new(),
            package: String::new(),
            imports: Vec::new(),
            symbols: Vec::new(),
            references: Vec::new(),
        },
    }
}
