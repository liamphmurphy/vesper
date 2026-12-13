//! A turn's generated instructions: the AGENTS.md section for ticket runs,
//! delegated sub agents and chats, and where each harness reads it. The
//! output is byte-stable; golden tests compare against generated files.

mod agents_md;

pub use agents_md::*;

use std::collections::{BTreeMap, HashMap};

use crate::agentdef::HARNESS_ANTIGRAVITY;
use crate::skills::SKILLS_EXCLUDE_FILE;

/// Where a turn's generated instructions are written; the turn wrapper puts
/// them at the top of AGENTS.md, above the repository's own.
pub const AGENTS_SECTION_PATH: &str = ".vesper-run/agents-section.md";

// agy caps every rule file (AGENTS.md included) at 24,000 bytes and cuts the
// rest. A chat's section alone can be larger, and the repository's AGENTS.md
// comes after it, so agy lost the repository's file on every turn. Always-on
// rule files under .agents/rules are each capped separately, so for agy the
// section is split across them and AGENTS.md keeps only the repository's file.
const AGY_RULES_DIR: &str = ".agents/rules";
const AGY_RULE_SLOTS: usize = 6;
/// Under agy's 24,000-byte cap, with the frontmatter.
const AGY_RULE_MAX_BYTES: usize = 22000;
const AGY_RULE_HEADER: &str = "---\ntrigger: always_on\n---\n\n";
const AGY_RULES_POINTER: &str =
    "<!-- Vesper's instructions for this turn are in .agents/rules/vesper-*.md -->\n";

/// A turn's generated instruction files and the workspace paths that must be
/// kept out of git.
///
/// A named struct rather than a tuple: dropping `git_exclude` made agy's
/// `.agents/rules/vesper-*.md` show up as untracked files, which failed the
/// `clean_worktree` PR gate and disabled gate caching on every Node Link turn.
/// Use [`InstructionFiles::merge_into`] to place both halves at once.
#[must_use = "place the files and keep `git_exclude` out of git (see `merge_into`)"]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstructionFiles {
    /// Workspace-relative path to file contents.
    pub files: BTreeMap<String, Vec<u8>>,
    /// Workspace paths (`/`-anchored git exclude patterns) the turn wrapper
    /// adds to `.git/info/exclude` through [`SKILLS_EXCLUDE_FILE`].
    pub git_exclude: Vec<String>,
}

impl InstructionFiles {
    /// Adds the files to `files` and appends `git_exclude` to
    /// [`SKILLS_EXCLUDE_FILE`], keeping whatever the skills already listed there.
    pub fn merge_into(self, files: &mut HashMap<String, Vec<u8>>) {
        files.extend(self.files);
        if !self.git_exclude.is_empty() {
            files
                .entry(SKILLS_EXCLUDE_FILE.to_string())
                .or_default()
                .extend(format!("{}\n", self.git_exclude.join("\n")).into_bytes());
        }
    }
}

/// Places a turn's generated instructions for its harness.
pub fn instruction_files(harness: &str, section: &[u8]) -> InstructionFiles {
    let mut files = BTreeMap::new();
    if harness != HARNESS_ANTIGRAVITY {
        files.insert(AGENTS_SECTION_PATH.to_string(), section.to_vec());
        return InstructionFiles {
            files,
            git_exclude: Vec::new(),
        };
    }
    // Never empty: the turn wrapper cats it into AGENTS.md, and a backend
    // needn't create a zero-length file.
    files.insert(
        AGENTS_SECTION_PATH.to_string(),
        AGY_RULES_POINTER.as_bytes().to_vec(),
    );
    let mut chunks = split_rule(&String::from_utf8_lossy(section), AGY_RULE_MAX_BYTES);
    if chunks.len() > AGY_RULE_SLOTS {
        // Past ~130 KB agy truncates the last file rather than losing it.
        let rest = chunks.split_off(AGY_RULE_SLOTS - 1).concat();
        chunks.push(rest);
    }
    // Every slot is written each turn, so a shorter section never leaves a
    // stale chunk from an earlier turn in the chat's workspace.
    let mut exclude = Vec::with_capacity(AGY_RULE_SLOTS);
    for i in 0..AGY_RULE_SLOTS {
        let path = format!("{AGY_RULES_DIR}/vesper-{:02}.md", i + 1);
        let body = chunks.get(i).map_or("", String::as_str);
        files.insert(
            path.clone(),
            format!("{AGY_RULE_HEADER}{body}").into_bytes(),
        );
        exclude.push(format!("/{path}"));
    }
    InstructionFiles {
        files,
        git_exclude: exclude,
    }
}

/// Cuts text into pieces of at most `max` bytes, at "## " headings where it
/// can and at line ends where a section is longer than `max`.
fn split_rule(text: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for mut block in split_before(text, "\n## ") {
        if cur.len() + block.len() <= max {
            cur.push_str(block);
            continue;
        }
        if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        while block.len() > max {
            let cut = match block.as_bytes()[..max].iter().rposition(|b| *b == b'\n') {
                Some(i) => i + 1,
                // One line longer than max: cut on a character boundary.
                None => (1..=max)
                    .rev()
                    .find(|i| block.is_char_boundary(*i))
                    .unwrap_or(max),
            };
            let cut = (cut..=block.len())
                .find(|i| block.is_char_boundary(*i))
                .unwrap_or(block.len());
            out.push(block[..cut].to_string());
            block = &block[cut..];
        }
        cur.push_str(block);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Splits s before each occurrence of sep (after its first character),
/// keeping sep with the piece it starts.
fn split_before<'a>(mut s: &'a str, sep: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    while !s.is_empty() {
        let first = s.chars().next().map_or(s.len(), char::len_utf8);
        match s[first..].find(sep) {
            None => {
                out.push(s);
                break;
            }
            Some(j) => {
                out.push(&s[..first + j]);
                s = &s[first + j..];
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
