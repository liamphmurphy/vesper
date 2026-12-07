//! Native syntax highlighting via `syntect` (pure-Rust `fancy-regex` engine), replacing the
//! JavaScriptCore Shiki bundle (`CodeHighlighter.swift`).
//!
//! Exports `Hl*`-prefixed types and functions through UniFFI. Supports all 26 language IDs used by
//! Vesper's markdown and code viewers, returning paired light/dark `#RRGGBB` colors per token.

use std::sync::OnceLock;

use syntect::easy::HighlightLines;
use syntect::highlighting::{Color, Theme, ThemeSet};
use syntect::parsing::{SyntaxReference, SyntaxSet};

/// Safety caps to keep highlighting fast and bounded on large diffs and minified files.
pub const MAX_HIGHLIGHT_BYTES: usize = 128 * 1024;
pub const MAX_HIGHLIGHT_LINES: usize = 2_500;
pub const MAX_LINE_LENGTH: usize = 4_000;

/// The 26 canonical language IDs supported by Vesper (matching `MarkdownSource.language(fromFence:)`).
const SUPPORTED_LANGUAGES: [&str; 26] = [
    "typescript",
    "tsx",
    "javascript",
    "jsx",
    "json",
    "go",
    "python",
    "ruby",
    "rust",
    "java",
    "kotlin",
    "swift",
    "c",
    "cpp",
    "csharp",
    "php",
    "shellscript",
    "yaml",
    "toml",
    "markdown",
    "html",
    "css",
    "scss",
    "sql",
    "docker",
    "make",
];

/// One highlighted token with paired light and dark `#RRGGBB` theme colors.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HlCodeToken {
    pub content: String,
    pub light: Option<String>,
    pub dark: Option<String>,
}

/// One highlighted line of code; concatenating `tokens[i].content` reproduces the original line
/// without its trailing `\n`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HlHighlightedLine {
    pub tokens: Vec<HlCodeToken>,
}

struct HighlightAssets {
    syntax_set: SyntaxSet,
    light_theme: Theme,
    dark_theme: Theme,
}

static ASSETS: OnceLock<HighlightAssets> = OnceLock::new();

fn assets() -> &'static HighlightAssets {
    ASSETS.get_or_init(|| {
        let syntax_set = SyntaxSet::load_defaults_newlines();
        let theme_set = ThemeSet::load_defaults();
        let light_theme = theme_set
            .themes
            .get("InspiredGitHub")
            .or_else(|| theme_set.themes.get("base16-ocean.light"))
            .cloned()
            .unwrap_or_default();
        let dark_theme = theme_set
            .themes
            .get("base16-ocean.dark")
            .or_else(|| theme_set.themes.get("Solarized (dark)"))
            .cloned()
            .unwrap_or_default();
        HighlightAssets {
            syntax_set,
            light_theme,
            dark_theme,
        }
    })
}

/// Returns the 26 supported canonical language IDs.
#[uniffi::export]
pub fn hl_supported_languages() -> Vec<String> {
    SUPPORTED_LANGUAGES
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

/// Returns `false` for empty, oversized, or minified inputs exceeding the safety caps.
#[uniffi::export]
pub fn hl_can_highlight(code: String) -> bool {
    can_highlight_str(&code)
}

fn can_highlight_str(code: &str) -> bool {
    if code.is_empty() || code.len() > MAX_HIGHLIGHT_BYTES {
        return false;
    }
    let mut lines: usize = 1;
    let mut current_line_bytes: usize = 0;
    for &byte in code.as_bytes() {
        if byte == b'\n' {
            lines += 1;
            if lines > MAX_HIGHLIGHT_LINES {
                return false;
            }
            current_line_bytes = 0;
        } else {
            current_line_bytes += 1;
            if current_line_bytes > MAX_LINE_LENGTH {
                return false;
            }
        }
    }
    true
}

/// Highlights `code` in `language`, returning one `HlHighlightedLine` per `\n`-delimited input line.
/// Returns `None` if `language` is unsupported or `code` fails `hl_can_highlight`.
#[uniffi::export]
pub fn hl_highlight_code(code: String, language: String) -> Option<Vec<HlHighlightedLine>> {
    if !can_highlight_str(&code) {
        return None;
    }
    let lang = language.as_str();
    if !SUPPORTED_LANGUAGES.contains(&lang) {
        return None;
    }

    let a = assets();
    if let Some(syntax) = resolve_syntect_syntax(&a.syntax_set, lang) {
        return Some(highlight_with_syntect(&code, syntax, a));
    }

    // Dedicated lightweight lexer fallback for languages not in syntect's default pack
    // (e.g. swift, kotlin, toml, docker).
    Some(highlight_with_fallback(&code, lang))
}

fn resolve_syntect_syntax<'a>(ss: &'a SyntaxSet, lang: &str) -> Option<&'a SyntaxReference> {
    let candidates: &[&str] = match lang {
        "typescript" | "tsx" | "javascript" | "jsx" => &["js", "JavaScript"],
        "json" => &["json", "JSON"],
        "go" => &["go", "Go"],
        "python" => &["py", "Python"],
        "ruby" => &["rb", "Ruby"],
        "rust" => &["rs", "Rust"],
        "java" => &["java", "Java"],
        "c" => &["c", "C"],
        "cpp" => &["cpp", "C++"],
        "csharp" => &["cs", "C#"],
        "php" => &["php", "PHP"],
        "shellscript" => &["sh", "bash", "Bourne Again Shell (bash)"],
        "yaml" => &["yaml", "yml", "YAML"],
        "markdown" => &["md", "Markdown"],
        "html" => &["html", "HTML"],
        "css" | "scss" => &["css", "CSS"],
        "sql" => &["sql", "SQL"],
        "make" => &["Makefile", "make"],
        // These 4 are not included in syntect's default syntax pack; use the dedicated fallback lexer.
        "kotlin" | "swift" | "toml" | "docker" => return None,
        _ => return None,
    };

    for &tok in candidates {
        if let Some(s) = ss
            .find_syntax_by_extension(tok)
            .or_else(|| ss.find_syntax_by_name(tok))
            .or_else(|| ss.find_syntax_by_token(tok))
        {
            return Some(s);
        }
    }
    None
}

fn format_hex(c: Color) -> String {
    format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b)
}

fn highlight_with_syntect(
    code: &str,
    syntax: &SyntaxReference,
    a: &HighlightAssets,
) -> Vec<HlHighlightedLine> {
    let mut light_hl = HighlightLines::new(syntax, &a.light_theme);
    let mut dark_hl = HighlightLines::new(syntax, &a.dark_theme);

    let mut out = Vec::new();
    let mut line_buf = String::new();

    for raw_line in code.split('\n') {
        if raw_line.is_empty() {
            // Still advance parser state with a newline so multi-line scopes stay accurate.
            let _ = light_hl.highlight_line("\n", &a.syntax_set);
            let _ = dark_hl.highlight_line("\n", &a.syntax_set);
            out.push(HlHighlightedLine { tokens: Vec::new() });
            continue;
        }

        line_buf.clear();
        line_buf.push_str(raw_line);
        line_buf.push('\n');

        let light_spans = light_hl
            .highlight_line(&line_buf, &a.syntax_set)
            .unwrap_or_default();
        let dark_spans = dark_hl
            .highlight_line(&line_buf, &a.syntax_set)
            .unwrap_or_default();

        let line_len = raw_line.len();
        let light_runs = clip_runs(&light_spans, line_len);
        let dark_runs = clip_runs(&dark_spans, line_len);

        let tokens = merge_theme_runs(raw_line, &light_runs, &dark_runs);
        out.push(HlHighlightedLine { tokens });
    }

    out
}

/// Converts syntect's `(Style, &str)` spans into `(end_byte_offset, "#RRGGBB")` runs clipped to
/// `line_len` (dropping the synthetic trailing `\n`).
fn clip_runs(
    spans: &[(syntect::highlighting::Style, &str)],
    line_len: usize,
) -> Vec<(usize, String)> {
    let mut runs = Vec::with_capacity(spans.len());
    let mut pos = 0usize;
    for &(style, text) in spans {
        if pos >= line_len {
            break;
        }
        let end = (pos + text.len()).min(line_len);
        if end > pos {
            runs.push((end, format_hex(style.foreground)));
            pos = end;
        }
    }
    if pos < line_len {
        runs.push((line_len, "#24292E".to_string()));
    }
    runs
}

/// Merges light and dark color runs on `line` and coalesces adjacent segments with identical
/// `(light, dark)` colors.
fn merge_theme_runs(
    line: &str,
    light_runs: &[(usize, String)],
    dark_runs: &[(usize, String)],
) -> Vec<HlCodeToken> {
    let mut tokens: Vec<HlCodeToken> = Vec::new();
    let mut pos = 0usize;
    let mut li = 0usize;
    let mut di = 0usize;
    let line_len = line.len();

    while pos < line_len {
        while li < light_runs.len() && light_runs[li].0 <= pos {
            li += 1;
        }
        while di < dark_runs.len() && dark_runs[di].0 <= pos {
            di += 1;
        }
        let l_end = light_runs.get(li).map_or(line_len, |r| r.0);
        let d_end = dark_runs.get(di).map_or(line_len, |r| r.0);
        let next = l_end.min(d_end).min(line_len);
        if next <= pos {
            break;
        }

        let light = light_runs.get(li).map(|r| r.1.clone());
        let dark = dark_runs.get(di).map(|r| r.1.clone());
        let slice = &line[pos..next];

        push_or_coalesce(&mut tokens, slice, light, dark);
        pos = next;
    }

    tokens
}

fn push_or_coalesce(
    tokens: &mut Vec<HlCodeToken>,
    content: &str,
    light: Option<String>,
    dark: Option<String>,
) {
    if content.is_empty() {
        return;
    }
    if let Some(last) = tokens.last_mut()
        && last.light == light
        && last.dark == dark
    {
        last.content.push_str(content);
        return;
    }
    tokens.push(HlCodeToken {
        content: content.to_string(),
        light,
        dark,
    });
}

// MARK: - Lightweight Lexer Fallback (Swift, Kotlin, TOML, Dockerfile)

#[derive(Clone, Copy)]
enum TokenKind {
    Plain,
    Keyword,
    String,
    Comment,
    Number,
    TypeOrSection,
    Property,
}

impl TokenKind {
    fn colors(self) -> (&'static str, &'static str) {
        // GitHub Light & GitHub Dark palettes
        match self {
            TokenKind::Plain => ("#24292E", "#E6EDF3"),
            TokenKind::Keyword => ("#D73A49", "#FF7B72"),
            TokenKind::String => ("#032F62", "#A5D6FF"),
            TokenKind::Comment => ("#6A737D", "#8B949E"),
            TokenKind::Number => ("#005CC5", "#79C0FF"),
            TokenKind::TypeOrSection => ("#6F42C1", "#D2A8FF"),
            TokenKind::Property => ("#22863A", "#7EE787"),
        }
    }
}

fn highlight_with_fallback(code: &str, lang: &str) -> Vec<HlHighlightedLine> {
    let mut in_block_comment = false;
    let mut out = Vec::new();
    for line in code.split('\n') {
        let tokens = match lang {
            "toml" => lex_toml_line(line),
            "docker" => lex_docker_line(line),
            "swift" => lex_c_family_line(line, SWIFT_KEYWORDS, &mut in_block_comment),
            "kotlin" => lex_c_family_line(line, KOTLIN_KEYWORDS, &mut in_block_comment),
            _ => lex_c_family_line(line, &[], &mut in_block_comment),
        };
        out.push(HlHighlightedLine { tokens });
    }
    out
}

fn emit(tokens: &mut Vec<HlCodeToken>, text: &str, kind: TokenKind) {
    let (l, d) = kind.colors();
    push_or_coalesce(tokens, text, Some(l.to_string()), Some(d.to_string()));
}

const SWIFT_KEYWORDS: &[&str] = &[
    "actor",
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "continue",
    "default",
    "defer",
    "do",
    "else",
    "enum",
    "extension",
    "fallthrough",
    "false",
    "fileprivate",
    "for",
    "func",
    "guard",
    "if",
    "import",
    "in",
    "init",
    "inout",
    "internal",
    "is",
    "let",
    "nil",
    "open",
    "operator",
    "override",
    "private",
    "protocol",
    "public",
    "repeat",
    "rethrows",
    "return",
    "self",
    "Self",
    "some",
    "static",
    "struct",
    "subscript",
    "super",
    "switch",
    "throw",
    "throws",
    "true",
    "try",
    "typealias",
    "var",
    "where",
    "while",
];

const KOTLIN_KEYWORDS: &[&str] = &[
    "abstract",
    "actual",
    "annotation",
    "as",
    "break",
    "by",
    "catch",
    "class",
    "companion",
    "const",
    "constructor",
    "continue",
    "data",
    "do",
    "else",
    "enum",
    "expect",
    "false",
    "finally",
    "for",
    "fun",
    "if",
    "import",
    "in",
    "init",
    "inline",
    "interface",
    "internal",
    "is",
    "lateinit",
    "null",
    "object",
    "open",
    "operator",
    "out",
    "override",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "sealed",
    "super",
    "suspend",
    "this",
    "throw",
    "true",
    "try",
    "typealias",
    "val",
    "var",
    "vararg",
    "when",
    "where",
    "while",
];

const DOCKER_DIRECTIVES: &[&str] = &[
    "ADD",
    "ARG",
    "CMD",
    "COPY",
    "ENTRYPOINT",
    "ENV",
    "EXPOSE",
    "FROM",
    "HEALTHCHECK",
    "LABEL",
    "MAINTAINER",
    "ONBUILD",
    "RUN",
    "SHELL",
    "STOPSIGNAL",
    "USER",
    "VOLUME",
    "WORKDIR",
];

fn lex_c_family_line(
    line: &str,
    keywords: &[&str],
    in_block_comment: &mut bool,
) -> Vec<HlCodeToken> {
    let mut tokens = Vec::new();
    let bytes = line.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;

    while i < n {
        if *in_block_comment {
            let start = i;
            while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < n {
                i += 2;
                *in_block_comment = false;
            } else {
                i = n;
            }
            emit(&mut tokens, &line[start..i], TokenKind::Comment);
            continue;
        }

        // Line comment `//`
        if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            emit(&mut tokens, &line[i..n], TokenKind::Comment);
            break;
        }

        // Block comment `/*`
        if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            *in_block_comment = true;
            while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < n {
                i += 2;
                *in_block_comment = false;
            } else {
                i = n;
            }
            emit(&mut tokens, &line[start..i], TokenKind::Comment);
            continue;
        }

        // Strings `"..."` or `'...'`
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            let start = i;
            i += 1;
            while i < n {
                if bytes[i] == b'\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            emit(&mut tokens, &line[start..i], TokenKind::String);
            continue;
        }

        // Attributes `@MainActor`, `@Composable`
        if bytes[i] == b'@'
            && i + 1 < n
            && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_')
        {
            let start = i;
            i += 1;
            while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            emit(&mut tokens, &line[start..i], TokenKind::TypeOrSection);
            continue;
        }

        // Numbers
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < n
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.')
            {
                i += 1;
            }
            emit(&mut tokens, &line[start..i], TokenKind::Number);
            continue;
        }

        // Identifiers / keywords / PascalCase types
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &line[start..i];
            let kind = if keywords.contains(&word) {
                TokenKind::Keyword
            } else if word.as_bytes()[0].is_ascii_uppercase() {
                TokenKind::TypeOrSection
            } else {
                TokenKind::Plain
            };
            emit(&mut tokens, word, kind);
            continue;
        }

        // UTF-8 safe single character fallback
        let ch = line[i..].chars().next().unwrap();
        let next = i + ch.len_utf8();
        emit(&mut tokens, &line[i..next], TokenKind::Plain);
        i = next;
    }

    tokens
}

fn lex_toml_line(line: &str) -> Vec<HlCodeToken> {
    let mut tokens = Vec::new();
    let trimmed_start = line.len() - line.trim_start().len();
    if trimmed_start > 0 {
        emit(&mut tokens, &line[..trimmed_start], TokenKind::Plain);
    }
    let rest = &line[trimmed_start..];
    if rest.is_empty() {
        return tokens;
    }

    // Whole-line comment
    if rest.starts_with('#') {
        emit(&mut tokens, rest, TokenKind::Comment);
        return tokens;
    }

    // Section header `[table]` or `[[array]]`
    if rest.starts_with('[') {
        if let Some(comment_pos) = find_unquoted(rest, b'#') {
            emit(&mut tokens, &rest[..comment_pos], TokenKind::TypeOrSection);
            emit(&mut tokens, &rest[comment_pos..], TokenKind::Comment);
        } else {
            emit(&mut tokens, rest, TokenKind::TypeOrSection);
        }
        return tokens;
    }

    // `key = value`
    if let Some(eq_pos) = find_unquoted(rest, b'=') {
        emit(&mut tokens, &rest[..eq_pos], TokenKind::Property);
        emit(&mut tokens, "=", TokenKind::Plain);
        lex_toml_value(&mut tokens, &rest[eq_pos + 1..]);
        return tokens;
    }

    lex_toml_value(&mut tokens, rest);
    tokens
}

fn lex_toml_value(tokens: &mut Vec<HlCodeToken>, text: &str) {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    while i < n {
        if bytes[i] == b'#' {
            emit(tokens, &text[i..n], TokenKind::Comment);
            break;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            let start = i;
            i += 1;
            while i < n {
                if quote == b'"' && bytes[i] == b'\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            emit(tokens, &text[start..i], TokenKind::String);
            continue;
        }
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < n
                && (bytes[i].is_ascii_alphanumeric()
                    || bytes[i] == b'_'
                    || bytes[i] == b'.'
                    || bytes[i] == b'-'
                    || bytes[i] == b':')
            {
                i += 1;
            }
            emit(tokens, &text[start..i], TokenKind::Number);
            continue;
        }
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < n
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
            {
                i += 1;
            }
            let word = &text[start..i];
            let kind = if word == "true" || word == "false" {
                TokenKind::Keyword
            } else {
                TokenKind::Plain
            };
            emit(tokens, word, kind);
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        let next = i + ch.len_utf8();
        emit(tokens, &text[i..next], TokenKind::Plain);
        i = next;
    }
}

fn lex_docker_line(line: &str) -> Vec<HlCodeToken> {
    let mut tokens = Vec::new();
    let trimmed_start = line.len() - line.trim_start().len();
    if trimmed_start > 0 {
        emit(&mut tokens, &line[..trimmed_start], TokenKind::Plain);
    }
    let rest = &line[trimmed_start..];
    if rest.is_empty() {
        return tokens;
    }
    if rest.starts_with('#') {
        emit(&mut tokens, rest, TokenKind::Comment);
        return tokens;
    }

    let word_end = rest
        .find(|c: char| c.is_ascii_whitespace())
        .unwrap_or(rest.len());
    let first_word = &rest[..word_end];
    let tail = if DOCKER_DIRECTIVES.contains(&first_word.to_ascii_uppercase().as_str()) {
        emit(&mut tokens, first_word, TokenKind::Keyword);
        &rest[word_end..]
    } else {
        rest
    };

    // Highlight strings, flags (`--from=...`), `$VAR`, numbers in the remainder.
    let bytes = tail.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    while i < n {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            let start = i;
            i += 1;
            while i < n {
                if bytes[i] == b'\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            emit(&mut tokens, &tail[start..i], TokenKind::String);
            continue;
        }
        if bytes[i] == b'$' {
            let start = i;
            i += 1;
            if i < n && bytes[i] == b'{' {
                while i < n && bytes[i] != b'}' {
                    i += 1;
                }
                if i < n {
                    i += 1;
                }
            } else {
                while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
            }
            emit(&mut tokens, &tail[start..i], TokenKind::Property);
            continue;
        }
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < n && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            emit(&mut tokens, &tail[start..i], TokenKind::Number);
            continue;
        }
        let ch = tail[i..].chars().next().unwrap();
        let next = i + ch.len_utf8();
        emit(&mut tokens, &tail[i..next], TokenKind::Plain);
        i = next;
    }

    tokens
}

fn find_unquoted(s: &str, needle: u8) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if q == b'"' && b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn is_valid_hex(s: &str) -> bool {
        s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
    }

    fn sample_for(lang: &str) -> &'static str {
        match lang {
            "typescript" => {
                "export function greet(name: string): number {\n  // comment\n  return name.length + 42;\n}"
            }
            "tsx" => {
                "export const App = () => {\n  const label = \"hello\";\n  return <div>{label}</div>;\n};"
            }
            "javascript" => "const x = 42;\nfunction hi(s) { return \"hi \" + s; } // ok",
            "jsx" => "function Card() {\n  const n = 3;\n  return <p>{\"ok\"}</p>;\n}",
            "json" => "{\n  \"name\": \"vesper\",\n  \"count\": 42,\n  \"ok\": true\n}",
            "go" => "package main\nfunc main() {\n\t// comment\n\tprintln(\"hi\", 42)\n}",
            "python" => "def greet(name):\n    # comment\n    return f\"hi {name}\" or 42",
            "ruby" => "def greet(name)\n  # comment\n  \"hi \" + name\nend",
            "rust" => {
                "pub fn add(a: i32, b: i32) -> i32 {\n    // comment\n    let s = \"ok\";\n    a + b + 1\n}"
            }
            "java" => "public class App {\n  // comment\n  int n = 42;\n  String s = \"hi\";\n}",
            "kotlin" => {
                "@Suppress(\"unused\")\nfun greet(name: String): Int {\n  // comment\n  return 42\n}"
            }
            "swift" => {
                "@MainActor\npublic struct Box {\n  // comment\n  let title = \"hi\"\n  let count = 42\n}"
            }
            "c" => "#include <stdio.h>\nint main(void) {\n  // comment\n  return 42;\n}",
            "cpp" => {
                "#include <string>\nint main() {\n  // comment\n  std::string s = \"hi\";\n  return 0;\n}"
            }
            "csharp" => {
                "public class C {\n  // comment\n  public int X = 42;\n  public string S = \"hi\";\n}"
            }
            "php" => "<?php\nfunction hi($n) {\n  // comment\n  return \"hi \" . 42;\n}",
            "shellscript" => {
                "#!/bin/sh\n# comment\nNAME=\"vesper\"\nif [ -n \"$NAME\" ]; then echo 42; fi"
            }
            "yaml" => "# config\nname: vesper\ncount: 42\nenabled: true",
            "toml" => "# config\n[package]\nname = \"vesper\"\nedition = 2021\nenabled = true",
            "markdown" => "# Heading\n\nSome **bold** and `code` and [link](https://example.com)",
            "html" => "<!DOCTYPE html>\n<div class=\"box\">Hello <!-- note --></div>",
            "css" => "/* style */\n.box { color: #ff0000; width: 42px; }",
            "scss" => "/* style */\n$accent: #ff0000;\n.box { color: $accent; width: 42px; }",
            "sql" => "-- query\nSELECT id, 'ok' FROM users WHERE count > 42;",
            "docker" => "# build\nFROM rust:1.82-alpine\nENV PORT=8080\nRUN echo \"hi $PORT\"",
            "make" => "# build\nTARGET := app\nall:\n\t@echo \"building $(TARGET)\"",
            _ => unreachable!("unexpected language {lang}"),
        }
    }

    #[test]
    fn supported_languages_has_exact_26_entries() {
        let langs = hl_supported_languages();
        assert_eq!(langs.len(), 26);
        let unique: HashSet<_> = langs.iter().collect();
        assert_eq!(unique.len(), 26);
        assert!(langs.contains(&"tsx".to_string()));
        assert!(langs.contains(&"swift".to_string()));
        assert!(langs.contains(&"docker".to_string()));
    }

    #[test]
    fn all_26_languages_produce_valid_multicolor_tokens_and_round_trip() {
        for lang in hl_supported_languages() {
            let code = sample_for(&lang);
            let lines = hl_highlight_code(code.to_string(), lang.clone())
                .unwrap_or_else(|| panic!("expected highlight for {lang}"));
            let expected_lines: Vec<&str> = code.split('\n').collect();
            assert_eq!(lines.len(), expected_lines.len(), "line count for {lang}");

            let mut light_colors = HashSet::new();
            let mut dark_colors = HashSet::new();
            for (got_line, want_str) in lines.iter().zip(expected_lines.iter()) {
                let rejoined: String = got_line.tokens.iter().map(|t| t.content.as_str()).collect();
                assert_eq!(&rejoined, want_str, "round-trip mismatch for {lang}");
                for tok in &got_line.tokens {
                    let l = tok
                        .light
                        .as_deref()
                        .unwrap_or_else(|| panic!("missing light color in {lang}"));
                    let d = tok
                        .dark
                        .as_deref()
                        .unwrap_or_else(|| panic!("missing dark color in {lang}"));
                    assert!(is_valid_hex(l), "invalid light hex {l} in {lang}");
                    assert!(is_valid_hex(d), "invalid dark hex {d} in {lang}");
                    light_colors.insert(l.to_string());
                    dark_colors.insert(d.to_string());
                }
            }
            assert!(
                light_colors.len() >= 2,
                "{lang} produced fewer than 2 light colors: {light_colors:?}"
            );
            assert!(
                dark_colors.len() >= 2,
                "{lang} produced fewer than 2 dark colors: {dark_colors:?}"
            );
        }
    }

    #[test]
    fn unknown_language_returns_none() {
        assert!(hl_highlight_code("x".into(), "cobol".into()).is_none());
        assert!(hl_highlight_code("x".into(), "".into()).is_none());
    }

    #[test]
    fn safety_caps_enforced() {
        assert!(!hl_can_highlight(String::new()));
        assert!(hl_can_highlight("let x = 1\nlet y = 2\n".into()));

        let too_many_bytes = "a\n".repeat((MAX_HIGHLIGHT_BYTES / 2) + 10);
        assert!(!hl_can_highlight(too_many_bytes.clone()));
        assert!(hl_highlight_code(too_many_bytes, "rust".into()).is_none());

        let too_many_lines = vec!["x"; MAX_HIGHLIGHT_LINES + 1].join("\n");
        assert!(!hl_can_highlight(too_many_lines.clone()));
        assert!(hl_highlight_code(too_many_lines, "rust".into()).is_none());

        let minified = "a".repeat(MAX_LINE_LENGTH + 1);
        assert!(!hl_can_highlight(minified.clone()));
        assert!(hl_highlight_code(minified, "javascript".into()).is_none());
    }

    #[test]
    fn trailing_newline_and_empty_lines_preserved() {
        let code = "let a = 1\n\nlet b = 2\n";
        let lines = hl_highlight_code(code.into(), "swift".into()).unwrap();
        assert_eq!(lines.len(), 4);
        assert!(lines[1].tokens.is_empty());
        assert!(lines[3].tokens.is_empty());
    }

    #[test]
    fn adjacent_identical_colors_are_coalesced() {
        let lines = hl_highlight_code("abc   def".into(), "swift".into()).unwrap();
        assert_eq!(lines.len(), 1);
        for pair in lines[0].tokens.windows(2) {
            assert!(
                pair[0].light != pair[1].light || pair[0].dark != pair[1].dark,
                "adjacent tokens with identical colors should be coalesced: {pair:?}"
            );
        }
    }
}
