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

/// Builds the open command for `"finder"`, `"terminal"`, or `"editor"`.
/// Returns `None` for `"finder"` (handled via NSWorkspace).
#[allow(clippy::too_many_arguments)]
#[uniffi::export]
pub fn sh_nav_workspace_open_command(
    target: String,
    dir: String,
    terminal_app: String,
    terminal_app_valid: bool,
    editor_is_app: bool,
    editor_app: String,
    editor_app_valid: bool,
    editor_command: String,
    editor_command_valid: bool,
) -> Option<ShNavOpenCommand> {
    match target.as_str() {
        "finder" => None,
        "terminal" => {
            let app = if terminal_app_valid {
                terminal_app
            } else {
                "Terminal".to_string()
            };
            Some(ShNavOpenCommand {
                file: "/usr/bin/open".to_string(),
                args: vec!["-a".to_string(), app, dir],
            })
        }
        "editor" => {
            if editor_is_app {
                let app = if editor_app_valid {
                    editor_app
                } else {
                    "Visual Studio Code".to_string()
                };
                Some(ShNavOpenCommand {
                    file: "/usr/bin/open".to_string(),
                    args: vec!["-a".to_string(), app, dir],
                })
            } else {
                let cmd = if editor_command_valid {
                    editor_command
                } else {
                    "nvim".to_string()
                };
                let line = format!("cd {} && {cmd} .", sh_nav_sh_quote(dir));
                Some(ShNavOpenCommand {
                    file: "/usr/bin/osascript".to_string(),
                    args: vec![
                        "-e".to_string(),
                        format!(
                            "tell application \"Terminal\" to do script {}",
                            sh_nav_apple_script_string(line)
                        ),
                        "-e".to_string(),
                        "tell application \"Terminal\" to activate".to_string(),
                    ],
                })
            }
        }
        _ => None,
    }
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
