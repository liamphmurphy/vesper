//! Host workspace containment checks and shell/AppleScript escaping (`WorkspaceOpen.swift`).

/// Process invocation to open a workspace directory.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavOpenCommand {
    pub file: String,
    pub args: Vec<String>,
}

fn normalize_posix(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        if part == "." {
            continue;
        }
        if part == ".." {
            out.pop();
            continue;
        }
        out.push(part);
    }
    format!("/{}", out.join("/"))
}

/// Whether `real_dir` is strictly inside one of `roots` (roots themselves do not count).
#[uniffi::export]
pub fn sh_nav_workspace_is_inside_roots(real_dir: String, roots: Vec<String>) -> bool {
    if !real_dir.starts_with('/') {
        return false;
    }
    let dir = normalize_posix(&real_dir);
    roots.iter().any(|root| {
        if !root.starts_with('/') {
            return false;
        }
        let mut r = normalize_posix(root);
        while r.ends_with('/') {
            r.pop();
        }
        let prefix = format!("{r}/");
        dir.starts_with(&prefix) && dir.len() > r.len() + 1
    })
}

/// Escapes a string for an AppleScript double-quoted literal.
#[uniffi::export]
pub fn sh_nav_apple_script_string(input: String) -> String {
    format!("\"{}\"", input.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Single-quotes a string for POSIX shells.
#[uniffi::export]
pub fn sh_nav_sh_quote(input: String) -> String {
    format!("'{}'", input.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_roots_and_quoting() {
        assert!(sh_nav_workspace_is_inside_roots(
            "/Users/a/ws/proj".into(),
            vec!["/Users/a/ws".into()]
        ));
        assert!(!sh_nav_workspace_is_inside_roots(
            "/Users/a/ws".into(),
            vec!["/Users/a/ws".into()]
        ));
        assert!(!sh_nav_workspace_is_inside_roots(
            "/Users/a/ws/../other".into(),
            vec!["/Users/a/ws".into()]
        ));
        assert_eq!(
            sh_nav_apple_script_string("say \"hi\" \\".into()),
            "\"say \\\"hi\\\" \\\\\""
        );
        assert_eq!(sh_nav_sh_quote("a'b".into()), "'a'\\''b'");
    }
}
