//! Segment-aware glob matching (`**`, `*`, `?`, `[...]`) matching `.vesper/gates.yaml`.

pub fn match_glob(pattern: &str, rel_path: &str) -> bool {
    let pat = pattern.trim().trim_start_matches("./");
    let rel = rel_path.trim().trim_start_matches("./");
    if pat.is_empty() || rel.is_empty() {
        return false;
    }
    let p_segs: Vec<&str> = pat.split('/').collect();
    let r_segs: Vec<&str> = rel.split('/').collect();
    match_segs(&p_segs, &r_segs)
}

pub fn match_any_glob(patterns: &[&str], rel_path: &str) -> bool {
    patterns.iter().any(|p| match_glob(p, rel_path))
}

pub fn match_any_glob_owned(patterns: &[String], rel_path: &str) -> bool {
    patterns.iter().any(|p| match_glob(p, rel_path))
}

fn match_segs(p: &[&str], r: &[&str]) -> bool {
    let Some((&first_p, rest_p)) = p.split_first() else {
        return r.is_empty();
    };
    if first_p == "**" {
        return (0..=r.len()).any(|i| match_segs(rest_p, &r[i..]));
    }
    let Some((&first_r, rest_r)) = r.split_first() else {
        return false;
    };
    match_segment(first_p, first_r) && match_segs(rest_p, rest_r)
}

/// Case-sensitive fnmatch for a single path segment (`*`, `?`, `[...]`).
fn match_segment(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    match_chars(&p, &t)
}

fn match_chars(p: &[char], t: &[char]) -> bool {
    let Some((&pc, rest_p)) = p.split_first() else {
        return t.is_empty();
    };
    match pc {
        '*' => {
            if match_chars(rest_p, t) {
                return true;
            }
            if let Some((_, rest_t)) = t.split_first() {
                return match_chars(p, rest_t);
            }
            false
        }
        '?' => {
            if let Some((_, rest_t)) = t.split_first() {
                match_chars(rest_p, rest_t)
            } else {
                false
            }
        }
        '[' => {
            let Some((&tc, rest_t)) = t.split_first() else {
                return false;
            };
            if let Some((matched, after_bracket)) = match_char_class(rest_p, tc) {
                matched && match_chars(after_bracket, rest_t)
            } else {
                // Unclosed `[` matches literally, like Python fnmatch.
                tc == '[' && match_chars(rest_p, rest_t)
            }
        }
        c => {
            if let Some((&tc, rest_t)) = t.split_first() {
                c == tc && match_chars(rest_p, rest_t)
            } else {
                false
            }
        }
    }
}

fn match_char_class(p: &[char], tc: char) -> Option<(bool, &[char])> {
    let mut idx = 0;
    let negate = matches!(p.first(), Some('!' | '^'));
    if negate {
        idx += 1;
    }
    let start = idx;
    let mut matched = false;
    while idx < p.len() {
        if p[idx] == ']' && idx > start {
            let result = if negate { !matched } else { matched };
            return Some((result, &p[idx + 1..]));
        }
        if idx + 2 < p.len() && p[idx + 1] == '-' && p[idx + 2] != ']' {
            if tc >= p[idx] && tc <= p[idx + 2] {
                matched = true;
            }
            idx += 3;
        } else {
            if tc == p[idx] {
                matched = true;
            }
            idx += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches_double_star_and_wildcards() {
        assert!(match_glob(
            "macos/Sources/**/*.swift",
            "macos/Sources/Vesper/App.swift"
        ));
        assert!(match_glob(
            "macos/Sources/**/*.swift",
            "macos/Sources/App.swift"
        ));
        assert!(!match_glob("macos/Sources/**/*.swift", "ios/App.swift"));
        assert!(match_glob(
            "**/*_tests.rs",
            "rust/crates/foo/src/bar_tests.rs"
        ));
        assert!(match_glob("docs/*.md", "docs/guide.md"));
        assert!(!match_glob("docs/*.md", "docs/dev/guide.md"));
        assert!(match_glob("file_[0-9].txt", "file_5.txt"));
        assert!(!match_glob("file_[0-9].txt", "file_a.txt"));
    }
}
