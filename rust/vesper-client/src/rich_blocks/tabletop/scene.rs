//! `scene`: role-play beats, narration, dialogue, action and table talk kept apart
//! (`ChatSceneSpec`). The body is JSON, or raw text with one beat per line.

use std::sync::LazyLock;

use fancy_regex::Regex;

use super::json::{self, trim_spaces};
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbScene {
    pub title: Option<String>,
    pub setting: Option<String>,
    pub beats: Vec<RbSceneBeat>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbSceneBeat {
    pub kind: RbSceneBeatKind,
    pub text: String,
    /// Set for dialogue only, as is `direction`.
    pub speaker: Option<String>,
    pub direction: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbSceneBeatKind {
    Narration,
    Dialogue,
    Action,
    Aside,
}

impl RbSceneBeat {
    /// A beat as the card draws it: dialogue nobody says is narration, and only dialogue keeps a
    /// speaker and a direction (Swift's `ChatSceneSpec.Beat.init`).
    fn new(
        kind: RbSceneBeatKind,
        text: String,
        speaker: Option<String>,
        direction: Option<String>,
    ) -> Self {
        let dialogue = kind == RbSceneBeatKind::Dialogue && speaker.is_some();
        if dialogue {
            RbSceneBeat {
                kind,
                text,
                speaker,
                direction,
            }
        } else {
            let kind = if kind == RbSceneBeatKind::Dialogue {
                RbSceneBeatKind::Narration
            } else {
                kind
            };
            RbSceneBeat {
                kind,
                text,
                speaker: None,
                direction: None,
            }
        }
    }

    fn plain(kind: RbSceneBeatKind, text: String) -> Self {
        RbSceneBeat::new(kind, text, None, None)
    }
}

const NO_BEATS: &str = "A scene needs at least one beat with text.";

/// Parses a `scene` fence body: JSON when it starts with "{", else raw text.
#[uniffi::export]
pub fn parse_rb_scene(source: String) -> Result<RbScene, RbError> {
    if !json::looks_like_json(&source) {
        return parse_raw(&source);
    }
    let obj = json::object(&source, "scene")?;
    let beats: Vec<RbSceneBeat> = json::objects(&obj, &["beats"])
        .into_iter()
        .filter_map(|row| {
            let text = json::string(row, &["text", "line"])?;
            let raw = json::string(row, &["type"])
                .map(|s| s.to_lowercase())
                .unwrap_or_default();
            let kind = match raw.as_str() {
                "dialogue" | "dialog" | "speech" | "line" => RbSceneBeatKind::Dialogue,
                "action" => RbSceneBeatKind::Action,
                "aside" => RbSceneBeatKind::Aside,
                _ => RbSceneBeatKind::Narration,
            };
            Some(RbSceneBeat::new(
                kind,
                text,
                json::string(row, &["speaker"]),
                json::string(row, &["direction"]),
            ))
        })
        .collect();
    if beats.is_empty() {
        return Err(RbError::invalid(NO_BEATS));
    }
    Ok(RbScene {
        title: json::string(&obj, &["title"]),
        setting: json::string(&obj, &["setting"]),
        beats,
    })
}

/// Swift's `CharacterSet.newlines`, which `components(separatedBy:)` splits on one by one.
fn is_newline(c: char) -> bool {
    matches!(
        c,
        '\n' | '\u{B}' | '\u{C}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// The raw text form: one beat per line. "Name: line" (up to three capitalized words, with an
/// optional "(direction)") is dialogue, a line in single *asterisks* or _underscores_ is action,
/// "((…))", "OOC:" and "> " are asides, a first "Setting:" line sets the scene, and anything else
/// is narration.
fn parse_raw(code: &str) -> Result<RbScene, RbError> {
    let mut setting = None;
    let mut beats = Vec::new();
    let lines = code
        .split(is_newline)
        .map(trim_spaces)
        .filter(|l| !l.is_empty());
    for (i, line) in lines.enumerate() {
        if i == 0 && has_prefix_ignoring_ascii_case(line, "setting:") {
            let rest = trim_spaces(&line["setting:".len()..]);
            if !rest.is_empty() {
                setting = Some(rest.to_string());
            }
            continue;
        }
        if let Some(beat) = raw_beat(line) {
            beats.push(beat);
        }
    }
    if beats.is_empty() {
        return Err(RbError::invalid(NO_BEATS));
    }
    Ok(RbScene {
        title: None,
        setting,
        beats,
    })
}

/// Whether `line` starts with the ASCII `prefix` in any case. Swift lowercases (or uppercases) the
/// whole line first, but only ASCII letters case-map onto these prefixes.
fn has_prefix_ignoring_ascii_case(line: &str, prefix: &str) -> bool {
    line.len() >= prefix.len()
        && line.is_char_boundary(prefix.len())
        && line[..prefix.len()].eq_ignore_ascii_case(prefix)
}

static SPEAKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:\*\*)?([A-Z][\w'’.\-]*(?:\s+[A-Z0-9][\w'’.\-]*){0,2})\s*(?:\(([^)]*)\))?\s*(?::\*\*|\*\*:|:(?!\d))\s*(.+)$",
    )
    .expect("speaker pattern")
});

/// `s` trimmed of spaces, nil when that leaves nothing.
fn clean(s: &str) -> Option<String> {
    let t = trim_spaces(s);
    (!t.is_empty()).then(|| t.to_string())
}

/// `s` without its first `first` and last `last` characters.
fn inner(s: &str, first: usize, last: usize) -> &str {
    let start = s.char_indices().nth(first).map_or(s.len(), |(i, _)| i);
    let end = s
        .char_indices()
        .rev()
        .nth(last.saturating_sub(1))
        .map_or(0, |(i, _)| i);
    if last == 0 {
        &s[start..]
    } else if start <= end {
        &s[start..end]
    } else {
        ""
    }
}

/// One raw line's beat; nil for a marked aside or action with nothing inside the marks.
fn raw_beat(line: &str) -> Option<RbSceneBeat> {
    use RbSceneBeatKind::*;
    let count = line.chars().count();
    if line.starts_with("((") && line.ends_with("))") && count > 4 {
        return clean(inner(line, 2, 2)).map(|t| RbSceneBeat::plain(Aside, t));
    }
    if has_prefix_ignoring_ascii_case(line, "ooc:") {
        return clean(&line[4..]).map(|t| RbSceneBeat::plain(Aside, t));
    }
    if let Some(rest) = line.strip_prefix('>') {
        return clean(rest).map(|t| RbSceneBeat::plain(Aside, t));
    }
    for mark in ['*', '_'] {
        let doubled = format!("{mark}{mark}");
        if count > 2
            && line.starts_with(mark)
            && line.ends_with(mark)
            && !line.starts_with(&doubled)
        {
            return clean(inner(line, 1, 1)).map(|t| RbSceneBeat::plain(Action, t));
        }
    }
    if let Ok(Some(m)) = SPEAKER.captures(line) {
        let speaker = m.get(1).map_or("", |g| g.as_str()).to_string();
        let direction = m.get(2).and_then(|g| clean(g.as_str()));
        let spoken = unquote(m.get(3).map_or("", |g| g.as_str()));
        if !spoken.is_empty() {
            return Some(RbSceneBeat::new(Dialogue, spoken, Some(speaker), direction));
        }
    }
    Some(RbSceneBeat::plain(Narration, line.to_string()))
}

/// A line without the quotes around it; the card adds its own.
fn unquote(s: &str) -> String {
    let t = trim_spaces(s);
    let (first, last) = (t.chars().next(), t.chars().next_back());
    for (open, close) in [('"', '"'), ('“', '”'), ('\'', '\''), ('‘', '’')] {
        if t.chars().count() >= 2 && first == Some(open) && last == Some(close) {
            return trim_spaces(inner(t, 1, 1)).to_string();
        }
    }
    t.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use RbSceneBeatKind::*;

    fn parse(src: &str) -> RbScene {
        parse_rb_scene(src.to_string()).expect("parses")
    }

    fn error(src: &str) -> String {
        parse_rb_scene(src.to_string()).unwrap_err().to_string()
    }

    fn beat(kind: RbSceneBeatKind, text: &str) -> RbSceneBeat {
        RbSceneBeat::plain(kind, text.into())
    }

    fn says(text: &str, speaker: &str, direction: Option<&str>) -> RbSceneBeat {
        RbSceneBeat::new(
            Dialogue,
            text.into(),
            Some(speaker.into()),
            direction.map(str::to_string),
        )
    }

    #[test]
    fn example_parses() {
        let spec = parse(
            r#"{"title":"The ford at dusk","setting":"Rain on the river stones; one lantern still burning.","beats":[{"type":"narration","text":"The water is louder than it should be."},{"type":"dialogue","speaker":"Midnight","direction":"quietly","text":"That lantern wasn't lit when we crossed."},{"type":"action","text":"She draws her blade and steps into the shallows."},{"type":"aside","text":"Roll Perception when you're ready."}]}"#,
        );
        assert_eq!(spec.title.as_deref(), Some("The ford at dusk"));
        assert_eq!(
            spec.setting.as_deref(),
            Some("Rain on the river stones; one lantern still burning.")
        );
        let kinds: Vec<_> = spec.beats.iter().map(|b| b.kind).collect();
        assert_eq!(kinds, [Narration, Dialogue, Action, Aside]);
        assert_eq!(spec.beats[1].speaker.as_deref(), Some("Midnight"));
        assert_eq!(spec.beats[1].direction.as_deref(), Some("quietly"));
    }

    #[test]
    fn dialogue_without_a_speaker_is_narration() {
        let spec = parse(
            r#"{"beats":[{"type":"dialogue","text":"Who's there?","direction":"loudly"},{"type":"monologue","text":"Odd"},{"type":"action"},{"type":"Speech","line":"Hey","speaker":"Bo"}]}"#,
        );
        assert_eq!(
            spec.beats,
            [
                beat(Narration, "Who's there?"),
                beat(Narration, "Odd"),
                says("Hey", "Bo", None)
            ]
        );
        assert_eq!(error(r#"{"beats":[]}"#), NO_BEATS);
        assert_eq!(error("\n  \n"), NO_BEATS);
        assert_eq!(error("{nope"), "This scene block isn't valid JSON.");
    }

    #[test]
    fn raw_text_reads_every_line_form() {
        let raw = "Setting: Rain on the river stones.\r\n\
            The water is louder than it should be.\n\
            \n\
            Midnight: That lantern wasn't lit when we crossed.\n\
            Bandit Captain (softly): \"Stay back, all of you.\"\n\
            **Guard 2:** Halt!\n\
            *She draws her blade.*\n\
            _The lantern gutters._\n\
            ((Roll Perception when you're ready.))\n\
            OOC: back in five\n\
            > Snacks are here\n\
            **Bold narration** with a colon: still narration\n\
            A long sentence that happens to contain: a colon.\n\
            At 3:00 the bell rang.\n\
            By 9:30 the ford was empty.";
        let spec = parse(raw);
        assert_eq!(spec.setting.as_deref(), Some("Rain on the river stones."));
        assert_eq!(spec.title, None);
        assert_eq!(
            spec.beats,
            [
                beat(Narration, "The water is louder than it should be."),
                says("That lantern wasn't lit when we crossed.", "Midnight", None),
                says("Stay back, all of you.", "Bandit Captain", Some("softly")),
                says("Halt!", "Guard 2", None),
                beat(Action, "She draws her blade."),
                beat(Action, "The lantern gutters."),
                beat(Aside, "Roll Perception when you're ready."),
                beat(Aside, "back in five"),
                beat(Aside, "Snacks are here"),
                beat(
                    Narration,
                    "**Bold narration** with a colon: still narration"
                ),
                beat(
                    Narration,
                    "A long sentence that happens to contain: a colon."
                ),
                beat(Narration, "At 3:00 the bell rang."),
                beat(Narration, "By 9:30 the ford was empty."),
            ]
        );
    }

    #[test]
    fn raw_edge_lines() {
        let spec = parse(
            "Midnight: Over here.\n*She waves.*\n(())\n((  ))\n* *\n**\nMara: “Quiet.”\nBo ( ): ‘Hi’\nSETTING: late\nooc:\nZed: \"\"",
        );
        assert_eq!(
            spec.beats,
            [
                says("Over here.", "Midnight", None),
                beat(Action, "She waves."),
                beat(Narration, "(())"),
                beat(Narration, "**"),
                says("Quiet.", "Mara", None),
                says("Hi", "Bo", None),
                says("late", "SETTING", None),
                beat(Narration, "Zed: \"\""),
            ]
        );
        assert_eq!(spec.setting, None, "only a first line sets the scene");
        assert_eq!(parse("Setting:\nHello").setting, None);
    }
}
