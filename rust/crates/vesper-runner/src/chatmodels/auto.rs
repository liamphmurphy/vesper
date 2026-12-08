//! Automatic effort and model routing for chats, ported from
//! `server/internal/chatmodels/auto.go`.
//!
//! A harness fixes its effort at launch, so a chat without a chosen effort
//! gets one per turn from the message itself, before the model sees it.
//! Routing reads the latest listing of each harness from a process-wide
//! cache: discovery can start a CLI, too slow to repeat for every message.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use regex::Regex;
use uuid::Uuid;
use vesper_harness::agentdef::EFFORTS;

use super::{Harness, Model};

#[allow(clippy::expect_used)]
fn re(p: &str) -> Regex {
    Regex::new(p).expect("static chatmodels regex")
}

// Go's `\b`, `\w` and `\s` are ASCII-only; these patterns spell that out so
// non-ASCII letters next to a keyword don't change the outcome.
static DEEP_ASK: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?-u:\b)(thorough(ly)?|deep[- ]dive|in[- ]depth|comprehensive(ly)?|architecture|redesign|refactor|migrate|migration|audit|root cause|think (hard|carefully))(?-u:\b)",
    )
});
static WORK_ASK: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?-u:\b)(implement|fix|debug|investigate|compare|analy[sz]e|research|failing|broken|bugs?|crash(es|ing)?)(?-u:\b)",
    )
});
/// A verb used as a request. Words like "make" or "test" are only work when
/// asked for: "does that make sense" and "the test passed" aren't.
static ASKED: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(^|[.!?,;:\n][\t\n\f\r ]*|(?-u:\b)(and|then|also|please|pls|you|let'?s|lets|need to|needs to|want to|like to|have to|should|must|go ahead and)[\t\n\f\r ]+)(implement|fix|debug|investigate|compare|analy[sz]e|research|add|build|change|update|write|create|review|set|make|remove|rename|test|plan|design|refactor|redesign|migrate|audit)(?-u:\b)",
    )
});
static THANKS: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^(thanks|thank you|thx|ty|nice|great|awesome|perfect|cool|sweet|love it|looks good|good (job|work))(?-u:\b)",
    )
});
static ONWARD: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)(but|now|next|let'?s)(?-u:\b)"));
static CODEISH: LazyLock<Regex> = LazyLock::new(|| {
    re(r"```|(?-u:\b)[0-9A-Za-z_-]+\.(go|ts|tsx|js|py|sql|md|ya?ml|json)(?-u:\b)")
});
static SMALL_MODEL: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?-u:\b)(haiku|mini|nano|flash|lite)(?-u:\b)"));
static LARGE_MODEL: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)(fable|max|pro)(?-u:\b)"));

/// The effort a message calls for: low for quick conversation and thanks,
/// scaling up with the size of the ask.
pub fn auto_level(text: &str) -> &'static str {
    let t = text.to_lowercase();
    let words = t.split_whitespace().count();
    if words <= 12
        && THANKS.is_match(&t)
        && !t.contains('?')
        && !ONWARD.is_match(&t)
        && !ASKED.is_match(&t)
        && !CODEISH.is_match(&t)
    {
        return "low";
    }
    if DEEP_ASK.is_match(&t) || words > 200 {
        "xhigh"
    } else if WORK_ASK.is_match(&t) || ASKED.is_match(&t) || CODEISH.is_match(&t) || words > 60 {
        "high"
    } else if words > 12 || (words >= 6 && t.contains('?')) {
        "medium"
    } else {
        "low"
    }
}

/// Whether lowered text quotes code or names a source file.
pub fn mentions_code(text: &str) -> bool {
    CODEISH.is_match(text)
}

/// The latest non-empty listing per workspace and harness.
static OFFERED: LazyLock<Mutex<HashMap<String, Vec<Model>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn offered() -> MutexGuard<'static, HashMap<String, Vec<Model>>> {
    // The map holds whole listings only, so a panicked writer can't leave
    // one half-written.
    OFFERED.lock().unwrap_or_else(PoisonError::into_inner)
}

fn offered_key(ws: Uuid, harness: &str) -> String {
    format!("{ws}/{harness}")
}

/// Keeps each harness's latest non-empty listing.
pub(crate) fn remember_offered(ws: Uuid, list: &[Harness]) {
    let mut cache = offered();
    for h in list.iter().filter(|h| !h.models.is_empty()) {
        cache.insert(offered_key(ws, &h.harness), h.models.clone());
    }
}

/// A copy of the cached listing (empty before the first one).
pub(crate) fn offered_models(ws: Uuid, harness: &str) -> Vec<Model> {
    offered()
        .get(&offered_key(ws, harness))
        .cloned()
        .unwrap_or_default()
}

/// `model` in a request routes the chat's model per turn until the person
/// picks one.
pub const MODEL_AUTO: &str = "auto";

// Model tiers, cheapest first. A harness's default model is always
// standard; others are placed by name, since the catalogs (Claude Code
// aliases, provider ids, Codex's list) share no tier field.
const TIER_SMALL: u8 = 0;
const TIER_STANDARD: u8 = 1;
const TIER_LARGE: u8 = 2;

fn model_tier(m: &Model) -> u8 {
    let name = format!("{} {}", m.id, m.label).to_lowercase();
    if m.default {
        TIER_STANDARD
    } else if SMALL_MODEL.is_match(&name) {
        TIER_SMALL
    } else if LARGE_MODEL.is_match(&name) {
        TIER_LARGE
    } else {
        TIER_STANDARD
    }
}

fn level_tier(level: &str) -> u8 {
    match level {
        "low" => TIER_SMALL,
        "xhigh" | "max" => TIER_LARGE,
        _ => TIER_STANDARD,
    }
}

/// The model an automatic chat runs its next turn on. A fresh segment has
/// no prompt cache yet, so it starts on the tier `level` calls for. An
/// ongoing one only moves up: a model's cache doesn't carry over, so
/// stepping down for a light turn would re-read the whole conversation
/// uncached, usually costing more than staying. A tier the harness doesn't
/// offer falls back to its default model. Before the catalog is listed it
/// keeps `current`.
pub fn auto_model(ws: Uuid, harness: &str, current: &str, level: &str, fresh: bool) -> String {
    let models = offered_models(ws, harness);
    if models.is_empty() {
        return current.to_string();
    }
    let mut by_tier: HashMap<u8, &str> = HashMap::new();
    let mut have = TIER_STANDARD;
    for m in &models {
        let t = model_tier(m);
        if !by_tier.contains_key(&t) || m.default {
            by_tier.insert(t, &m.id);
        }
        if m.id == current {
            have = t;
        }
    }
    let want = level_tier(level);
    if !fresh && want <= have {
        return current.to_string();
    }
    if let Some(id) = by_tier.get(&want) {
        return id.to_string();
    }
    if let Some(id) = by_tier.get(&TIER_STANDARD)
        && (fresh || have < TIER_STANDARD)
    {
        return id.to_string();
    }
    current.to_string()
}

fn effort_index(e: &str) -> Option<usize> {
    EFFORTS.iter().position(|x| *x == e)
}

/// The effort to run `model` at for `level`: the highest it offers at or
/// below `level`, else its lowest. Empty (the harness default) when the
/// model has no effort control or the catalog isn't listed yet. A model the
/// catalog doesn't list (the definition's alias) gets the harness default
/// model's efforts.
pub fn auto_effort(ws: Uuid, harness: &str, model: &str, level: &str) -> String {
    let models = offered_models(ws, harness);
    let mut efforts: &[String] = &[];
    for m in &models {
        if m.id == model {
            efforts = &m.efforts;
            break;
        }
        if m.default {
            efforts = &m.efforts;
        }
    }
    let Some(first) = efforts.first() else {
        return String::new();
    };
    // Go's slices.Index is -1 for an unknown level or effort.
    let rank = |e: &str| effort_index(e).map_or(-1, |i| i as i64);
    let mut pick = first;
    for e in efforts {
        if rank(e) <= rank(level) {
            pick = e;
        }
    }
    pick.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(id: &str, label: &str, default: bool, efforts: &[&str]) -> Model {
        Model {
            id: id.into(),
            label: label.into(),
            default,
            efforts: efforts.iter().map(|s| s.to_string()).collect(),
            default_effort: String::new(),
        }
    }

    fn harness(name: &str, models: Vec<Model>) -> Harness {
        Harness {
            harness: name.into(),
            models,
            ..Harness::default()
        }
    }

    #[test]
    fn auto_level_cases() {
        for (text, want) in [
            ("thanks!", "low"),
            ("what's up?", "low"),
            ("how long did that run take?", "medium"),
            ("fix the failing test", "high"),
            ("look at chat.go", "high"),
            ("do a thorough audit of the runner", "xhigh"),
            ("thanks, that refactor looks great", "low"),
            ("thanks for the fix", "low"),
            ("does that make sense", "low"),
            ("the test passed", "low"),
            ("cool, add a test", "high"),
            ("thanks, fix that too", "high"),
            ("thanks, now refactor the runner", "xhigh"),
            ("cool, refactor it", "xhigh"),
            ("thanks, is chat.go ready?", "high"),
            ("why is the test failing?", "high"),
            ("can you make it faster", "high"),
            ("make me a battle map", "high"),
        ] {
            assert_eq!(auto_level(text), want, "{text}");
        }
        assert!(mentions_code("see main.go"));
        assert!(!mentions_code("see the main file"));
    }

    #[test]
    fn auto_effort_cases() {
        let ws = Uuid::new_v4();
        assert_eq!(auto_effort(ws, "codex", "any", "high"), "");
        remember_offered(
            ws,
            &[harness(
                "codex",
                vec![
                    m("big", "", true, &["low", "medium", "high", "xhigh"]),
                    m("mini", "", false, &["medium", "high"]),
                    m("none", "", false, &[]),
                ],
            )],
        );
        for (model, level, want) in [
            ("big", "low", "low"),
            ("big", "xhigh", "xhigh"),
            ("mini", "low", "medium"),
            ("mini", "xhigh", "high"),
            ("none", "high", ""),
            ("alias", "medium", "medium"),
        ] {
            assert_eq!(
                auto_effort(ws, "codex", model, level),
                want,
                "{model} {level}"
            );
        }
    }

    #[test]
    fn auto_model_cases() {
        let ws = Uuid::new_v4();
        assert_eq!(
            auto_model(ws, "claude-code", "default", "xhigh", true),
            "default"
        );
        remember_offered(
            ws,
            &[
                harness(
                    "claude-code",
                    vec![
                        m("default", "Default (recommended)", true, &[]),
                        m("opus", "Opus 5.5", false, &[]),
                        m("fable", "Fable 5.2", false, &[]),
                        m("haiku", "Haiku 5.5", false, &[]),
                    ],
                ),
                harness(
                    "codex",
                    vec![
                        m("gpt-6-codex", "", true, &[]),
                        m("gpt-6-codex-mini", "", false, &[]),
                    ],
                ),
            ],
        );
        for (name, h, current, level, fresh, want) in [
            (
                "fresh light turn starts small",
                "claude-code",
                "default",
                "low",
                true,
                "haiku",
            ),
            (
                "fresh ordinary turn starts on the default",
                "claude-code",
                "haiku",
                "high",
                true,
                "default",
            ),
            (
                "fresh deep turn starts large",
                "claude-code",
                "default",
                "xhigh",
                true,
                "fable",
            ),
            (
                "ongoing never steps down",
                "claude-code",
                "fable",
                "low",
                false,
                "fable",
            ),
            (
                "ongoing default stays for a light turn",
                "claude-code",
                "default",
                "low",
                false,
                "default",
            ),
            (
                "ongoing small moves up",
                "claude-code",
                "haiku",
                "medium",
                false,
                "default",
            ),
            (
                "ongoing moves up to large",
                "claude-code",
                "default",
                "xhigh",
                false,
                "fable",
            ),
            (
                "a named standard model counts as standard",
                "claude-code",
                "opus",
                "high",
                false,
                "opus",
            ),
            (
                "missing large tier keeps the default",
                "codex",
                "gpt-6-codex",
                "xhigh",
                false,
                "gpt-6-codex",
            ),
            (
                "missing large tier, small moves to the default",
                "codex",
                "gpt-6-codex-mini",
                "xhigh",
                false,
                "gpt-6-codex",
            ),
            (
                "codex mini is small",
                "codex",
                "gpt-6-codex",
                "low",
                true,
                "gpt-6-codex-mini",
            ),
        ] {
            assert_eq!(auto_model(ws, h, current, level, fresh), want, "{name}");
        }
    }
}
