use std::path::{Path, PathBuf};

use grep_matcher::Matcher;
use grep_regex::RegexMatcherBuilder;
use grep_searcher::sinks::UTF8;
use grep_searcher::{BinaryDetection, SearcherBuilder};
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;

use crate::protocol::RawGrepHit;

const IGNORED_DIRS: &[&str] = &[
    "vendor",
    "node_modules",
    ".git",
    "dist",
    "build",
    ".build",
    ".vesper-run",
    ".lazyagents",
    "third_party",
    "target",
    "__pycache__",
    ".venv",
    ".gradle",
];

pub struct GrepOptions<'a> {
    pub root: &'a str,
    pub pattern: &'a str,
    pub literal: bool,
    pub case_insensitive: bool,
    pub path_prefix: &'a str,
    pub glob: &'a str,
    pub max_hits: usize,
}

pub fn run_grep(opts: &GrepOptions<'_>) -> Result<(Vec<RawGrepHit>, bool), String> {
    if opts.pattern.trim().is_empty() {
        return Err("pattern is required".to_string());
    }
    let root = Path::new(opts.root);
    if !root.exists() {
        return Err(format!("root does not exist: {}", opts.root));
    }

    let max_hits = if opts.max_hits == 0 {
        2000
    } else {
        opts.max_hits
    };

    let matcher = RegexMatcherBuilder::new()
        .fixed_strings(opts.literal)
        .case_insensitive(opts.case_insensitive)
        .build(opts.pattern)
        .map_err(|e| format!("invalid pattern: {e}"))?;

    let prefix = opts
        .path_prefix
        .trim()
        .trim_start_matches("./")
        .trim_matches('/')
        .replace('\\', "/");

    let walk_root: PathBuf = if prefix.is_empty() {
        root.to_path_buf()
    } else {
        let candidate = root.join(&prefix);
        if candidate.exists() {
            candidate
        } else {
            root.to_path_buf()
        }
    };

    let mut walk = WalkBuilder::new(&walk_root);
    walk.hidden(false)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .ignore(false)
        .parents(false)
        .sort_by_file_path(|a, b| a.cmp(b));

    if !opts.glob.trim().is_empty() {
        let mut overrides = OverrideBuilder::new(root);
        let glob_pat = opts.glob.trim();
        let normalized_glob = if glob_pat.contains('/') {
            glob_pat.to_string()
        } else {
            format!("**/{glob_pat}")
        };
        overrides
            .add(&normalized_glob)
            .map_err(|e| format!("invalid glob: {e}"))?;
        let built = overrides
            .build()
            .map_err(|e| format!("build glob overrides: {e}"))?;
        walk.overrides(built);
    }

    walk.filter_entry(|entry| {
        if entry.depth() == 0 {
            return true;
        }
        if entry.file_type().is_some_and(|ft| ft.is_dir())
            && let Some(name) = entry.file_name().to_str()
        {
            return !IGNORED_DIRS.contains(&name);
        }
        true
    });

    let mut searcher = SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .line_number(true)
        .build();

    let mut hits = Vec::new();
    let mut truncated = false;

    for entry in walk.build() {
        let Ok(dent) = entry else {
            continue;
        };
        if !dent.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let full_path = dent.path();
        let Ok(rel) = full_path.strip_prefix(root) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if !prefix.is_empty() && rel_str != prefix && !rel_str.starts_with(&format!("{prefix}/")) {
            continue;
        }

        let _ = searcher.search_path(
            &matcher,
            full_path,
            UTF8(|line_num, line_text| {
                if hits.len() >= max_hits {
                    truncated = true;
                    return Ok(false);
                }
                let trimmed = line_text.trim_end_matches(['\r', '\n']);
                let col = matcher
                    .find(trimmed.as_bytes())
                    .ok()
                    .flatten()
                    .map(|m| m.start() + 1)
                    .unwrap_or(1);
                hits.push(RawGrepHit {
                    file: rel_str.clone(),
                    line: line_num as usize,
                    column: col,
                    text: trimmed.to_string(),
                });
                Ok(true)
            }),
        );

        if truncated {
            break;
        }
    }

    Ok((hits, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn grep_respects_ignored_dirs_globs_and_max_hits() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("vesper-cg-grep-{nanos}"));
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("target")).unwrap();
        fs::write(
            dir.join("src/app.rs"),
            "pub fn needle_alpha() {}\n// NEEDLE_BETA\n",
        )
        .unwrap();
        fs::write(dir.join("src/note.md"), "needle_alpha in docs\n").unwrap();
        fs::write(dir.join("target/gen.rs"), "pub fn needle_alpha() {}\n").unwrap();

        let (hits, truncated) = run_grep(&GrepOptions {
            root: dir.to_str().unwrap(),
            pattern: "needle_",
            literal: true,
            case_insensitive: true,
            path_prefix: "",
            glob: "*.rs",
            max_hits: 10,
        })
        .unwrap();
        assert!(!truncated);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].file, "src/app.rs");
        assert_eq!(hits[0].line, 1);
        assert_eq!(hits[1].line, 2);

        let (limited, was_trunc) = run_grep(&GrepOptions {
            root: dir.to_str().unwrap(),
            pattern: "needle_",
            literal: true,
            case_insensitive: true,
            path_prefix: "",
            glob: "",
            max_hits: 1,
        })
        .unwrap();
        assert!(was_trunc);
        assert_eq!(limited.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
