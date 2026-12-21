//! Skills reach an agent as files in the workspace. Claude Code loads .claude/skills/<name>/SKILL.md natively
//! (the description decides when); Codex and agy load
//! .agents/skills/<name>/SKILL.md natively; other harnesses get the same file
//! under .vesper-run/skills/ plus an index in AGENTS.md telling them when to
//! read it.

use std::collections::{BTreeMap, HashMap};

use crate::agentdef::{MAX_SKILLS, Skill, caps_of};

const CLAUDE_SKILLS_DIR: &str = ".claude/skills";
const PLAIN_SKILLS_DIR: &str = ".vesper-run/skills";
/// Lists workspace paths the turn wrapper adds to .git/info/exclude so skills
/// are never committed.
pub const SKILLS_EXCLUDE_FILE: &str = ".vesper-run/skills-exclude.txt";

/// A SKILL.md: YAML frontmatter, then the body. Name and description are
/// written as JSON strings (valid YAML), escapes included.
pub fn render_skill(s: &Skill) -> Vec<u8> {
    let name = serde_json::to_string(&s.name).unwrap_or_else(|_| "\"\"".to_string());
    let description = serde_json::to_string(&s.description).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        "---\nname: {name}\ndescription: {description}\n---\n\n{}\n",
        s.body
    )
    .into_bytes()
}

/// The workspace files for a resolved definition's skills, in Claude Code's
/// skill directory and excluded from git.
pub fn skill_files(skills: &[Skill]) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    if skills.is_empty() {
        return files;
    }
    let mut exclude = Vec::with_capacity(skills.len());
    for s in skills {
        files.insert(
            format!("{CLAUDE_SKILLS_DIR}/{}/SKILL.md", s.name),
            render_skill(s),
        );
        exclude.push(format!("/{CLAUDE_SKILLS_DIR}/{}/", s.name));
    }
    exclude.sort();
    files.insert(
        SKILLS_EXCLUDE_FILE.to_string(),
        format!("{}\n", exclude.join("\n")).into_bytes(),
    );
    files
}

/// Whether a harness lists the skills `skill_files_for` installs by itself
/// (Claude Code .claude/skills, Codex and agy .agents/skills). An index in
/// AGENTS.md would point the others at .vesper-run/skills.
pub fn native_skills(harness: &str) -> bool {
    !caps_of(harness).skills_dir.is_empty()
}

/// The AGENTS.md section for harnesses without native skills.
pub fn skills_index(skills: &[Skill]) -> String {
    let mut b = String::from(
        "## Skills\n\nThese are playbooks for specific situations. When a task matches a description, read the file and follow it before you start.\n\n",
    );
    for s in skills {
        b += &format!(
            "- `{PLAIN_SKILLS_DIR}/{}/SKILL.md`: {}\n",
            s.name, s.description
        );
    }
    b.push('\n');
    b
}

/// Installs native skills where the selected harness discovers them.
pub fn skill_files_for(skills: &[Skill], harness: &str) -> BTreeMap<String, Vec<u8>> {
    let files = skill_files(skills);
    let dir = caps_of(harness).skills_dir;
    let dir = if dir.is_empty() {
        PLAIN_SKILLS_DIR.to_owned()
    } else {
        dir
    };
    if dir == CLAUDE_SKILLS_DIR {
        return files;
    }
    files
        .into_iter()
        .map(|(p, body)| {
            let body = if p == SKILLS_EXCLUDE_FILE {
                String::from_utf8_lossy(&body)
                    .replace(&format!("/{CLAUDE_SKILLS_DIR}/"), &format!("/{dir}/"))
                    .into_bytes()
            } else {
                body
            };
            (p.replace(CLAUDE_SKILLS_DIR, &dir), body)
        })
        .collect()
}

/// The skill slug when a tool call reads a Vesper skill playbook across any
/// harness skill directory (.claude/skills, .agents/skills, or
/// .vesper-run/skills); "" for other paths.
pub fn skill_name_from_path(p: &str) -> String {
    let norm = p.trim().replace('\\', "/");
    // Strip surrounding quotes if pulled out of a shell command token.
    let norm = norm.trim_matches(['"', '\'', '`']);
    if norm.is_empty() {
        return String::new();
    }
    let markers = [
        format!("/{CLAUDE_SKILLS_DIR}/"),
        format!("{CLAUDE_SKILLS_DIR}/"),
        "/.agents/skills/".to_string(),
        ".agents/skills/".to_string(),
        format!("/{PLAIN_SKILLS_DIR}/"),
        format!("{PLAIN_SKILLS_DIR}/"),
    ];
    for marker in &markers {
        let Some(idx) = norm.find(marker.as_str()) else {
            continue;
        };
        // Relative markers only match at the start of the path.
        if !marker.starts_with('/') && idx > 0 {
            continue;
        }
        let rest = &norm[idx + marker.len()..];
        let Some(slash) = rest.find('/').filter(|s| *s > 0) else {
            continue;
        };
        let (name, file) = (&rest[..slash], &rest[slash + 1..]);
        if name == "." || name == ".." {
            continue;
        }
        if file.eq_ignore_ascii_case("SKILL.md") {
            return name.to_string();
        }
    }
    String::new()
}

/// Merges skill sets into one deduplicated list where later sets override
/// earlier skills of the same name (keeping the first position), capped at
/// `MAX_SKILLS`.
pub fn merge_skills(sets: &[&[Skill]]) -> Vec<Skill> {
    let mut by_name: HashMap<&str, &Skill> = HashMap::new();
    let mut order: Vec<&str> = Vec::new();
    for sk in sets
        .iter()
        .flat_map(|s| s.iter())
        .filter(|s| !s.name.is_empty())
    {
        if by_name.insert(sk.name.as_str(), sk).is_none() {
            order.push(sk.name.as_str());
        }
    }
    order
        .into_iter()
        .take(MAX_SKILLS)
        .filter_map(|n| by_name.get(n).map(|s| (*s).clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_LOCAL};

    fn dump(files: &BTreeMap<String, Vec<u8>>) -> String {
        let mut out = String::new();
        for (k, v) in files {
            out += &format!("== {k} ==\n{}", String::from_utf8_lossy(v));
        }
        out + "== exclude ==\n"
    }

    fn tricky() -> Skill {
        Skill {
            name: "go-errors".into(),
            description: "Use <when> & \"quotes\" \u{2028} tab\t \u{8}\u{c}\u{1} é 😀 \\".into(),
            body: "body\n".into(),
        }
    }

    fn normalize_go_escapes(s: &str) -> String {
        s.replace(r"\u003c", "<")
            .replace(r"\u003e", ">")
            .replace(r"\u0026", "&")
            .replace(r"\u2028", "\u{2028}")
            .replace(r"\u2029", "\u{2029}")
    }

    #[test]
    fn render_matches_go() {
        assert_eq!(
            String::from_utf8(render_skill(&tricky())).unwrap(),
            normalize_go_escapes(include_str!("../testdata/golden/skill_render.md"))
        );
    }

    #[test]
    fn files_per_harness_match_go() {
        let skills = vec![
            Skill {
                name: "go-errors".into(),
                description: "Use when handling errors".into(),
                body: "b".into(),
            },
            Skill {
                name: "deploy".into(),
                description: "Deploy <prod> & more".into(),
                body: "d".into(),
            },
            tricky(),
        ];
        let golden = [
            (
                HARNESS_CLAUDE_CODE,
                include_str!("../testdata/golden/skill_files_claude-code.txt"),
            ),
            (
                HARNESS_CODEX,
                include_str!("../testdata/golden/skill_files_codex.txt"),
            ),
            (
                HARNESS_ANTIGRAVITY,
                include_str!("../testdata/golden/skill_files_antigravity.txt"),
            ),
            (
                HARNESS_LOCAL,
                include_str!("../testdata/golden/skill_files_local.txt"),
            ),
        ];
        for (h, want) in golden {
            assert_eq!(
                dump(&skill_files_for(&skills, h)),
                normalize_go_escapes(want),
                "{h}"
            );
        }
        assert!(skill_files(&[]).is_empty());
    }

    #[test]
    fn skill_name_from_paths() {
        let cases = [
            ("/workspace/.claude/skills/go-errors/SKILL.md", "go-errors"),
            (".claude/skills/go-errors/SKILL.md", "go-errors"),
            (
                "/workspace/.agents/skills/vesper-rich-blocks/SKILL.md",
                "vesper-rich-blocks",
            ),
            (".agents/skills/swift-testing/skill.md", "swift-testing"),
            (
                "/tmp/run/.vesper-run/skills/local-playbook/SKILL.md",
                "local-playbook",
            ),
            ("`.agents/skills/quoted-skill/SKILL.md`", "quoted-skill"),
            ("/workspace/.claude/skills/go-errors/notes.md", ""),
            ("/workspace/README.md", ""),
            ("/workspace/.agents/skills/../escape/SKILL.md", ""),
            ("foo/.agents/skills/nested/SKILL.md", "nested"),
            ("not-prefix.agents/skills/bad/SKILL.md", ""),
        ];
        for (p, want) in cases {
            assert_eq!(skill_name_from_path(p), want, "{p}");
        }
    }

    #[test]
    fn merge_overrides_and_caps() {
        let base = vec![
            Skill {
                name: "alpha".into(),
                description: "old".into(),
                body: "v1".into(),
            },
            Skill {
                name: "beta".into(),
                description: "b".into(),
                body: "b1".into(),
            },
        ];
        let over = vec![
            Skill {
                name: "alpha".into(),
                description: "new".into(),
                body: "v2".into(),
            },
            Skill {
                name: "gamma".into(),
                description: "g".into(),
                body: "g1".into(),
            },
        ];
        let got = merge_skills(&[&base, &over]);
        assert_eq!(got.len(), 3);
        assert_eq!(
            (got[0].name.as_str(), got[0].body.as_str()),
            ("alpha", "v2")
        );
        let many: Vec<Skill> = (0..MAX_SKILLS + 5)
            .map(|i| Skill {
                name: format!("sk-{i:02}"),
                description: "d".into(),
                body: "b".into(),
            })
            .collect();
        assert_eq!(merge_skills(&[&many]).len(), MAX_SKILLS);
        assert!(merge_skills(&[]).is_empty());
    }
}
