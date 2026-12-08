//! Fail-closed POSIX shell AST classifier for tool-policy scope checks.
//! Ported from `server/internal/runs/shellpolicy.go`.
//!
//! Recognizes only a small literal subset of POSIX shell (simple commands,
//! literal single/double quotes, `;`/`\n`/`&&`/`||`/`|`, subshells `( ... )`,
//! and `[fd]>/dev/null` output redirects). Anything dynamic (`$`, backticks,
//! `$(...)`, `<(...)`, assignments, non-`/dev/null` redirects, `&`, compound
//! constructs, syntax errors, nesting depth > 4) fails closed to
//! `execution_scopes`.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

#[allow(clippy::expect_used)]
static READ_SED_RANGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]+(,[0-9]+)?p$").expect("static sed range regex"));

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SimpleCall {
    pub args: Vec<String>,
    pub has_redirs: bool,
    pub background: bool,
    pub negated: bool,
    pub has_assigns: bool,
}

#[derive(Debug, Clone)]
enum Expr {
    Call {
        args: Vec<String>,
        redirs: Vec<Redir>,
        background: bool,
        negated: bool,
        has_assigns: bool,
    },
    Binary {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Subshell {
        stmts: Vec<Expr>,
        redirs: Vec<Redir>,
        background: bool,
    },
    Unsupported,
}

#[derive(Debug, Clone)]
struct Redir {
    is_out_only: bool,
    dest: Option<String>,
}

/// Parses a single literal simple command (no pipes/lists/redirects/assigns/
/// background/negation/metacharacters). Used by `image_outbox_tool`.
pub(crate) fn parse_single_literal_call(command: &str) -> Option<SimpleCall> {
    let stmts = parse_script(command)?;
    if stmts.len() != 1 {
        return None;
    }
    match &stmts[0] {
        Expr::Call {
            args,
            redirs,
            background,
            negated,
            has_assigns,
        } => Some(SimpleCall {
            args: args.clone(),
            has_redirs: !redirs.is_empty(),
            background: *background,
            negated: *negated,
            has_assigns: *has_assigns,
        }),
        _ => None,
    }
}

/// Classifies a shell command string into required scopes.
/// Mirrors `server/internal/runs/shellpolicy.go::shellScopes`.
pub fn shell_scopes(command: &str, depth: usize) -> Vec<String> {
    if depth > 4 {
        return execution_scopes(command);
    }
    let Some(stmts) = parse_script(command) else {
        return execution_scopes(command);
    };
    if stmts.is_empty() {
        return execution_scopes(command);
    }
    let mut scopes = Vec::<String>::new();
    {
        let mut add = |scope: &str| {
            if !scopes.iter().any(|s| s == scope) {
                scopes.push(scope.to_string());
            }
        };
        for s in &stmts {
            eval_stmt(s, depth, &mut add);
        }
    }
    if scopes.is_empty() {
        return vec!["tests:run".to_string()];
    }
    if scopes.iter().any(|s| s == "tests:run") {
        for sc in execution_scopes(command) {
            if !scopes.iter().any(|s| s == &sc) {
                scopes.push(sc);
            }
        }
    }
    scopes
}

fn eval_stmt(expr: &Expr, depth: usize, add: &mut impl FnMut(&str)) {
    match expr {
        Expr::Unsupported => add("tests:run"),
        Expr::Binary { left, right, .. } => {
            eval_stmt(left, depth, add);
            eval_stmt(right, depth, add);
        }
        Expr::Subshell {
            stmts,
            redirs,
            background,
        } => {
            if *background {
                add("tests:run");
                return;
            }
            for r in redirs {
                if !r.is_out_only || r.dest.as_deref() != Some("/dev/null") {
                    add("tests:run");
                }
            }
            for child in stmts {
                eval_stmt(child, depth, add);
            }
        }
        Expr::Call {
            args,
            redirs,
            background,
            has_assigns,
            ..
        } => {
            if *background {
                add("tests:run");
                return;
            }
            for r in redirs {
                if !r.is_out_only || r.dest.as_deref() != Some("/dev/null") {
                    add("tests:run");
                }
            }
            if *has_assigns {
                add("tests:run");
                return;
            }
            for sc in literal_command_scopes(args, depth) {
                add(&sc);
            }
        }
    }
}

fn literal_command_scopes(args: &[String], depth: usize) -> Vec<String> {
    let execution = || vec!["tests:run".to_string()];
    if args.is_empty() {
        return execution();
    }
    let shell = args[0].as_str();
    if matches!(
        shell,
        "sh" | "bash" | "zsh" | "/bin/sh" | "/bin/bash" | "/bin/zsh" | "/usr/bin/bash"
    ) {
        if args.len() == 3 && (args[1] == "-c" || args[1] == "-lc") {
            return shell_scopes(&args[2], depth + 1);
        }
        return execution();
    }
    // Do not accept arbitrary executables merely because their basename matches.
    let base = Path::new(args[0].as_str())
        .file_name()
        .and_then(|s| s.to_str());
    if base != Some(args[0].as_str()) {
        return execution();
    }
    let read = || vec!["repo:read".to_string()];
    match args[0].as_str() {
        "cat" | "ls" | "pwd" | "grep" | "head" | "tail" | "wc" | "cd" => read(),
        "sed" => {
            if args.len() >= 3 && args[1] == "-n" && READ_SED_RANGE.is_match(&args[2]) {
                for arg in &args[3..] {
                    if arg.starts_with('-') {
                        return execution();
                    }
                }
                return read();
            }
            execution()
        }
        "rg" => {
            for a in &args[1..] {
                if a.starts_with("--pre") || a.starts_with("--hostname-bin") {
                    return execution();
                }
            }
            read()
        }
        "git" => {
            let mut i = 1;
            if i < args.len() && args[i] == "--no-pager" {
                i += 1;
            }
            while i + 1 < args.len() && args[i] == "-C" {
                i += 2;
            }
            if i >= args.len() {
                return execution();
            }
            match args[i].as_str() {
                "status" | "diff" | "log" | "show" | "rev-parse" | "ls-files" | "ls-tree"
                | "grep" => {
                    for a in &args[i + 1..] {
                        if a.starts_with("--output")
                            || a.starts_with("--ext-diff")
                            || a.starts_with("--textconv")
                            || a.starts_with("-O")
                            || a.starts_with("--open-files-in-pager")
                        {
                            return execution();
                        }
                    }
                    read()
                }
                "push" => {
                    for a in &args[i + 1..] {
                        if a.starts_with('-')
                            && a != "--set-upstream"
                            && a != "-u"
                            && a != "--dry-run"
                        {
                            return vec!["tests:run".to_string(), "repo:write".to_string()];
                        }
                    }
                    vec!["repo:write".to_string()]
                }
                _ => execution_scopes(&args.join(" ")),
            }
        }
        _ => execution_scopes(&args.join(" ")),
    }
}

pub(crate) fn execution_scopes(command: &str) -> Vec<String> {
    let lower = command.to_ascii_lowercase();
    let is_git_write = lower.contains("git")
        && (lower.contains("commit")
            || lower.contains("push")
            || lower.contains("checkout")
            || lower.contains("reset"));
    let is_gh_write = lower.contains("gh")
        && (lower.contains("create") || lower.contains("merge") || lower.contains("edit"));
    if is_git_write || is_gh_write {
        return vec!["tests:run".to_string(), "repo:write".to_string()];
    }
    vec!["tests:run".to_string()]
}

// --- Minimal fail-closed POSIX shell parser ---

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Word(Option<String>), // None => dynamic/non-literal word
    Semi,
    Newline,
    Amp,
    AndIf,
    OrIf,
    Pipe,
    PipeAmp,
    LParen,
    RParen,
    RedirOut,
    RedirOther,
}

fn tokenize(src: &str) -> Option<Vec<Tok>> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    let mut toks = Vec::new();

    while i < n {
        match bytes[i] {
            b' ' | b'\t' | b'\r' => {
                i += 1;
            }
            b'#' => {
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'\n' => {
                toks.push(Tok::Newline);
                i += 1;
            }
            b';' => {
                if i + 1 < n && bytes[i + 1] == b';' {
                    return None; // case terminator
                }
                toks.push(Tok::Semi);
                i += 1;
            }
            b'&' => {
                if i + 1 < n && bytes[i + 1] == b'&' {
                    toks.push(Tok::AndIf);
                    i += 2;
                } else if i + 1 < n && bytes[i + 1] == b'>' {
                    toks.push(Tok::RedirOther);
                    i += 2;
                    if i < n && bytes[i] == b'>' {
                        i += 1;
                    }
                } else {
                    toks.push(Tok::Amp);
                    i += 1;
                }
            }
            b'|' => {
                if i + 1 < n && bytes[i + 1] == b'|' {
                    toks.push(Tok::OrIf);
                    i += 2;
                } else if i + 1 < n && bytes[i + 1] == b'&' {
                    toks.push(Tok::PipeAmp);
                    i += 2;
                } else {
                    toks.push(Tok::Pipe);
                    i += 1;
                }
            }
            b'(' => {
                toks.push(Tok::LParen);
                i += 1;
            }
            b')' => {
                toks.push(Tok::RParen);
                i += 1;
            }
            b'>' => {
                if i + 1 < n && matches!(bytes[i + 1], b'>' | b'&' | b'|' | b'(') {
                    toks.push(Tok::RedirOther);
                    i += 2;
                } else {
                    toks.push(Tok::RedirOut);
                    i += 1;
                }
            }
            b'<' => {
                // Process substitution `<(...)` or any input redirection fails closed.
                if i + 1 < n && bytes[i + 1] == b'(' {
                    return None;
                }
                toks.push(Tok::RedirOther);
                i += 1;
                if i < n && matches!(bytes[i], b'<' | b'&' | b'>') {
                    i += 1;
                    if i < n && bytes[i] == b'<' {
                        i += 1;
                    }
                }
            }
            _ => {
                // Check for fd-prefixed redirect like `2>/dev/null` or `2>&1`.
                let start = i;
                while i < n && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i > start && i < n && (bytes[i] == b'>' || bytes[i] == b'<') {
                    if bytes[i] == b'>'
                        && !(i + 1 < n && matches!(bytes[i + 1], b'>' | b'&' | b'|' | b'('))
                    {
                        toks.push(Tok::RedirOut);
                        i += 1;
                        continue;
                    }
                    toks.push(Tok::RedirOther);
                    i += 1;
                    if i < n && matches!(bytes[i], b'>' | b'<' | b'&' | b'|') {
                        i += 1;
                    }
                    continue;
                }
                i = start;
                let (word, next_i) = read_word(src, i)?;
                toks.push(Tok::Word(word));
                i = next_i;
            }
        }
    }
    Some(toks)
}

fn read_word(src: &str, mut i: usize) -> Option<(Option<String>, usize)> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut out = String::new();
    let mut is_literal = true;

    while i < n {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' | b';' | b'&' | b'|' | b'(' | b')' | b'>' | b'<' => {
                break;
            }
            b'\'' => {
                // Single-quoted literal.
                i += 1;
                let start = i;
                while i < n && bytes[i] != b'\'' {
                    i += 1;
                }
                if i >= n {
                    return None; // unclosed quote
                }
                out.push_str(&src[start..i]);
                i += 1;
            }
            b'"' => {
                // Double-quoted: literal only if no `$` or `` ` `` expansions.
                i += 1;
                while i < n && bytes[i] != b'"' {
                    match bytes[i] {
                        b'\\' if i + 1 < n => {
                            let next = bytes[i + 1];
                            if matches!(next, b'"' | b'\\' | b'$' | b'`') {
                                out.push(next as char);
                                i += 2;
                            } else if next == b'\n' {
                                i += 2;
                            } else {
                                out.push('\\');
                                i += 1;
                            }
                        }
                        b'$' | b'`' => {
                            is_literal = false;
                            i += 1;
                        }
                        _ => {
                            let ch = src[i..].chars().next()?;
                            out.push(ch);
                            i += ch.len_utf8();
                        }
                    }
                }
                if i >= n {
                    return None; // unclosed quote
                }
                i += 1;
            }
            b'\\' => {
                if i + 1 < n {
                    if bytes[i + 1] == b'\n' {
                        i += 2;
                    } else {
                        let ch = src[i + 1..].chars().next()?;
                        out.push(ch);
                        i += 1 + ch.len_utf8();
                    }
                } else {
                    is_literal = false;
                    i += 1;
                }
            }
            b'$' | b'`' => {
                // Parameter expansion, `$'...'`, `$"..."`, `$(...)`, backticks -> dynamic!
                return None;
            }
            _ => {
                let ch = src[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }

    Some((if is_literal { Some(out) } else { None }, i))
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn bump(&mut self) -> Option<Tok> {
        if self.pos < self.toks.len() {
            let t = self.toks[self.pos].clone();
            self.pos += 1;
            Some(t)
        } else {
            None
        }
    }

    fn skip_seps(&mut self) {
        while matches!(self.peek(), Some(Tok::Semi | Tok::Newline)) {
            self.bump();
        }
    }

    fn parse_list(&mut self, stop_at_rparen: bool) -> Option<Vec<Expr>> {
        let mut stmts = Vec::new();
        self.skip_seps();
        while let Some(t) = self.peek() {
            if stop_at_rparen && *t == Tok::RParen {
                break;
            }
            let mut expr = self.parse_and_or()?;
            if matches!(self.peek(), Some(Tok::Amp)) {
                self.bump();
                expr = mark_background(expr);
            }
            stmts.push(expr);
            self.skip_seps();
        }
        Some(stmts)
    }

    fn parse_and_or(&mut self) -> Option<Expr> {
        let mut left = self.parse_pipeline()?;
        while matches!(self.peek(), Some(Tok::AndIf | Tok::OrIf)) {
            self.bump();
            while matches!(self.peek(), Some(Tok::Newline)) {
                self.bump();
            }
            let right = self.parse_pipeline()?;
            left = Expr::Binary {
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Some(left)
    }

    fn parse_pipeline(&mut self) -> Option<Expr> {
        let mut negated = false;
        if let Some(Tok::Word(Some(w))) = self.peek()
            && w == "!"
        {
            negated = true;
            self.bump();
        }
        let mut left = self.parse_command(negated)?;
        while matches!(self.peek(), Some(Tok::Pipe | Tok::PipeAmp)) {
            let is_pipe_amp = matches!(self.bump(), Some(Tok::PipeAmp));
            while matches!(self.peek(), Some(Tok::Newline)) {
                self.bump();
            }
            let right = self.parse_command(false)?;
            if is_pipe_amp {
                left = Expr::Unsupported;
            } else {
                left = Expr::Binary {
                    left: Box::new(left),
                    right: Box::new(right),
                };
            }
        }
        Some(left)
    }

    fn parse_command(&mut self, negated: bool) -> Option<Expr> {
        if matches!(self.peek(), Some(Tok::LParen)) {
            self.bump();
            let stmts = self.parse_list(true)?;
            if !matches!(self.bump(), Some(Tok::RParen)) {
                return None;
            }
            let mut redirs = Vec::new();
            while matches!(self.peek(), Some(Tok::RedirOut | Tok::RedirOther)) {
                redirs.push(self.parse_redir()?);
            }
            return Some(Expr::Subshell {
                stmts,
                redirs,
                background: false,
            });
        }

        let mut args = Vec::new();
        let mut redirs = Vec::new();
        let mut has_assigns = false;
        let mut dynamic = false;

        while let Some(tok) = self.peek() {
            match tok {
                Tok::RedirOut | Tok::RedirOther => {
                    redirs.push(self.parse_redir()?);
                }
                Tok::Word(_) => {
                    let Some(Tok::Word(w)) = self.bump() else {
                        unreachable!();
                    };
                    match w {
                        None => dynamic = true,
                        Some(s) => {
                            if args.is_empty() {
                                // Reserved shell keywords start compound commands -> unsupported.
                                if matches!(
                                    s.as_str(),
                                    "if" | "for"
                                        | "while"
                                        | "until"
                                        | "case"
                                        | "select"
                                        | "function"
                                        | "{"
                                        | "coproc"
                                        | "time"
                                        | "[["
                                ) {
                                    return None;
                                }
                                if is_env_assign(&s) {
                                    has_assigns = true;
                                    continue;
                                }
                            }
                            args.push(s);
                        }
                    }
                }
                _ => break,
            }
        }

        if args.is_empty() && redirs.is_empty() && !has_assigns {
            return None;
        }
        if dynamic {
            return Some(Expr::Unsupported);
        }
        Some(Expr::Call {
            args,
            redirs,
            background: false,
            negated,
            has_assigns,
        })
    }

    fn parse_redir(&mut self) -> Option<Redir> {
        let is_out_only = matches!(self.bump(), Some(Tok::RedirOut));
        let dest = match self.bump() {
            Some(Tok::Word(w)) => w,
            _ => return None,
        };
        Some(Redir { is_out_only, dest })
    }
}

fn mark_background(expr: Expr) -> Expr {
    match expr {
        Expr::Call {
            args,
            redirs,
            negated,
            has_assigns,
            ..
        } => Expr::Call {
            args,
            redirs,
            background: true,
            negated,
            has_assigns,
        },
        Expr::Subshell { stmts, redirs, .. } => Expr::Subshell {
            stmts,
            redirs,
            background: true,
        },
        Expr::Binary { .. } | Expr::Unsupported => Expr::Unsupported,
    }
}

fn is_env_assign(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn parse_script(src: &str) -> Option<Vec<Expr>> {
    let toks = tokenize(src)?;
    let mut parser = Parser { toks, pos: 0 };
    let stmts = parser.parse_list(false)?;
    if parser.pos != parser.toks.len() {
        return None;
    }
    Some(stmts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoper_shell_permissions_read_only() {
        let read_cases = [
            "rg -n 'func.*Active' server; cat README.md",
            "sed -n '1,165p' internal/tracker/service.go; sed -n '280,601p' internal/tracker/service.go",
            "/bin/zsh -lc 'git status --short --branch'",
            r#"/bin/zsh -lc 'cd server && rg -n "tests:run" internal | head -40'"#,
            "git -C server log -5 --oneline; git diff --exit-code",
            "rg missing . 2>/dev/null || pwd",
        ];
        for cmd in read_cases {
            let got = shell_scopes(cmd, 0);
            assert_eq!(got, vec!["repo:read"], "cmd: {cmd}");
        }
    }

    #[test]
    fn scoper_shell_permissions_execution_required() {
        let exec_cases = [
            "cat README.md; go test ./...",
            "rg --pre=evil x .",
            "rg --hostname-bin=evil x .",
            "cat $(touch owned)",
            "cat <(touch owned)",
            "cat README.md > owned",
            "cat README.md &",
            "git diff --output=owned",
            "git show --textconv HEAD",
            "git -c core.pager=evil log",
            "git grep --open-files-in-pager=evil x",
            "git grep -Oevil x",
            "git diff -Oowned",
            "sed -n '1,3p' -e 'e touch owned' README.md",
            "sed -n '1w owned' README.md",
            "eval 'cat README.md'",
            "PATH=evil cat README.md",
            "./cat README.md",
            "/bin/zsh -lc 'cat README.md; touch owned'",
        ];
        for cmd in exec_cases {
            let got = shell_scopes(cmd, 0);
            assert!(
                got.iter().any(|s| s == "tests:run"),
                "execution allowed as read for {cmd:?}: {got:?}"
            );
        }
    }

    #[test]
    fn shipping_does_not_require_tests() {
        for cmd in [
            "git push origin HEAD",
            "/bin/zsh -lc 'git push -u origin HEAD'",
        ] {
            let got = shell_scopes(cmd, 0);
            assert_eq!(got, vec!["repo:write"], "cmd: {cmd}");
        }
        let got = shell_scopes("git push origin $(printf HEAD) && go test ./...", 0);
        assert!(got.iter().any(|s| s == "tests:run"));
        assert!(got.iter().any(|s| s == "repo:write"));
    }
}
