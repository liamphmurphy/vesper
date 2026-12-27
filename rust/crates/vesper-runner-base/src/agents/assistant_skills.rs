//! Chat playbooks delivered as harness skills.
//!
//! Playbooks for features a turn rarely uses go to the harness as skills,
//! not into AGENTS.md: every harness (Claude Code, Codex, agy) lists a
//! skill's name and description and loads its body only when the task
//! matches. Inline, they made a chat's AGENTS.md several times bigger than
//! agy's 24,000-byte rule cap and Codex's default `project_doc_max_bytes`,
//! so the repository's own AGENTS.md at the end was cut off
//! (LAZYAGENTS-253). The descriptions are what a model sees when deciding,
//! so each names the tools and the moment to read it.

use std::sync::LazyLock;

use vesper_harness::agentdef::{OptionalFeature, Skill};

use super::assistant::{
    ASSISTANT_AUDIO_SECTION, ASSISTANT_CANVAS_SECTION, ASSISTANT_CUSTOM_APPS_SECTION,
    ASSISTANT_KNOWLEDGE_DETAIL_SECTION, ASSISTANT_PDF_SECTION, ASSISTANT_PERSONA_CHARACTER_SECTION,
    ASSISTANT_PLAYGROUND_SECTION, ASSISTANT_PR_GATES_SECTION, ASSISTANT_SVG_SECTION,
    ASSISTANT_VIDEO_SECTION, ASSISTANT_VISUAL_BLOCKS_SECTION, feature_on, workflow_build_section,
    workspace_tools_section,
};

/// Specifies every rich reply block (run, estimate, statblock, …). The
/// macOS parser tests read the same file and parse each of its examples, so
/// the playbook and the app can't drift apart.
pub const RICH_BLOCKS_PLAYBOOK: &str = include_str!("../../../../../protocol/rich_blocks_skill.md");

/// A playbook as a skill. The body keeps its section heading.
fn assistant_skill(name: &str, description: &str, section: &str) -> Skill {
    Skill {
        name: name.to_owned(),
        description: description.to_owned(),
        body: section.trim().to_owned(),
    }
}

pub static SKILL_VIDEOS: LazyLock<Skill> = LazyLock::new(|| {
    assistant_skill(
        "vesper-videos",
        "Read before making a video for the person (start_video, update_video, finish_video, fail_video): how to render it in the workspace, the stills check, progress files and the video card.",
        ASSISTANT_VIDEO_SECTION,
    )
});

pub static SKILL_AUDIO: LazyLock<Skill> = LazyLock::new(|| {
    assistant_skill(
        "vesper-audio",
        "Read before making music or a sound for the person (start_audio, update_audio, finish_audio, fail_audio): how to render it with code, measure it and hand it to the audio card.",
        ASSISTANT_AUDIO_SECTION,
    )
});

pub static SKILL_PLAYGROUND: LazyLock<Skill> = LazyLock::new(|| {
    assistant_skill(
        "vesper-playground",
        "Read before letting the person try a web UI or API you built (start_playground, playground_status, stop_playground, set_playground_openapi) or mapping an app's API: processes, routes, the playground card and checking your work in it.",
        ASSISTANT_PLAYGROUND_SECTION,
    )
});

pub static SKILL_PR_GATES: LazyLock<Skill> = LazyLock::new(|| {
    assistant_skill(
        "vesper-pr-gates",
        "Read before pushing a branch or opening a PR (run_pr_gates, request_push), when a gate fails, when the person asks to skip the gates, or before changing gate config: merge-first ordering, gate result reuse, draft backup, skipping and remediation.",
        ASSISTANT_PR_GATES_SECTION,
    )
});

pub static SKILL_CANVASES: LazyLock<Skill> = LazyLock::new(|| {
    assistant_skill(
        "vesper-canvases",
        "Read before creating or changing a canvas, design or mockup (canvas_create, canvas_patch, canvas_comment, design_create, design_patch, create_mockup): drafts the person revises with you, mockups for them to approve, wireframes, flows and diagrams, and answering their comments.",
        ASSISTANT_CANVAS_SECTION,
    )
});

pub static SKILL_CUSTOM_APPS: LazyLock<Skill> = LazyLock::new(|| {
    assistant_skill(
        "vesper-custom-apps",
        "Read before building, changing or querying a Custom App, a persistent app at /apps/<slug> with its own SQLite database, real React 19 UI, and optional Nix/polyglot backend (list_custom_apps, get_custom_app, create_custom_app, update_custom_app, custom_app_sql, sync_custom_app_nix_profile, delete_custom_app).",
        ASSISTANT_CUSTOM_APPS_SECTION,
    )
});

pub static SKILL_PDFS: LazyLock<Skill> = LazyLock::new(|| {
    assistant_skill(
        "vesper-pdfs",
        "Read before making a PDF with render_pdf: page setup, offline HTML and CSS, embedding Knowledge and Library images, visual QA of previews, the pdf card, and placing PDFs in Knowledge.",
        ASSISTANT_PDF_SECTION,
    )
});

/// The workflow-building playbook. With Event triggers off it neither
/// mentions them nor names their tools.
fn workflow_editing_skill(off: &[OptionalFeature]) -> Skill {
    let description = if off.contains(&OptionalFeature::Triggers) {
        "Read before building or changing one of the person's workflows (list_workflows, read_workflow, propose_workflow_edit): node types (including branch and deterministic action nodes), opt-in tool_scopes, local model pinning, checks, gates, and image steps."
    } else {
        "Read before building or changing one of the person's workflows or event automations (list_workflows, read_workflow, propose_workflow_edit, list_triggers, propose_trigger, test_trigger): node types (including branch and deterministic action nodes), opt-in tool_scopes, local model pinning, checks, gates, and image steps."
    };
    assistant_skill(
        "vesper-workflow-editing",
        description,
        &workflow_build_section(off),
    )
}

pub static SKILL_SVG_IMAGES: LazyLock<Skill> = LazyLock::new(|| {
    assistant_skill(
        "vesper-svg-images",
        "Read before drawing any SVG in a reply (svg-image or svg-steps blocks, an SVG canvas): required structure, the theme palette, and layout rules for diagrams.",
        ASSISTANT_SVG_SECTION,
    )
});

pub static SKILL_RICH_BLOCKS: LazyLock<Skill> = LazyLock::new(|| {
    assistant_skill(
        "vesper-rich-blocks",
        "Read before writing a run, stacktrace, changeset, flame, logs, cron, code-tour, estimate, decision, positions, palette, gauge, annotate, ask, quiz, week, workout, recipe, itinerary, briefing, statblock, initiative, handout or scene block in a chat reply, Knowledge page or Doc: when each fits, its JSON fields and a working example.",
        RICH_BLOCKS_PLAYBOOK,
    )
});

/// How a quiz card ties into saved flashcards: only true while the
/// workspace has Flashcards and Learn on.
const QUIZ_SAVED_CARDS_SENTENCE: &str = " Give a card's `cardId` (from create_retention_cards or list_retention_cards) and the rating is logged to its FSRS schedule; without one, the card offers to add itself to `deck`.";

/// The rich blocks playbook for a chat whose workspace has `off` off: with
/// Flashcards and Learn off, a quiz is practice in the chat alone.
fn rich_blocks_skill(off: &[OptionalFeature]) -> Skill {
    let mut skill = (*SKILL_RICH_BLOCKS).clone();
    if !feature_on(Some(OptionalFeature::Learning), off) {
        skill.body = skill.body.replacen(QUIZ_SAVED_CARDS_SENTENCE, "", 1);
    }
    skill
}

pub static SKILL_PERSONA_CHARACTER: LazyLock<Skill> = LazyLock::new(|| {
    assistant_skill(
        "vesper-persona-character",
        "Read before designing or iterating on an animated 64x64 SVG character for a persona (propose_persona_character, or character_svg on propose_persona): viewBox rules, currentColor, action-state animations (idle, thinking, reading, coding, creating, needs-you), and layer visibility.",
        ASSISTANT_PERSONA_CHARACTER_SECTION,
    )
});

pub static SKILL_VISUAL_BLOCKS: LazyLock<Skill> = LazyLock::new(|| {
    assistant_skill(
        "vesper-visual-blocks",
        "For weather, album covers, movie posters, interactive estimates or composable `ui` replies. Read before writing a chart, map, stats, diff, compare, timeline, tree, compare-images, graph, plot, datatable, code-group, kv, json-tree, http, tabs, details, gallery, or product fenced block: exact JSON fields and rules.",
        ASSISTANT_VISUAL_BLOCKS_SECTION,
    )
});

/// Only the `ui` composition guide, so composing a reply doesn't also load
/// every other block's JSON schema from `vesper-visual-blocks`.
pub static SKILL_UI_COMPOSITION: LazyLock<Skill> = LazyLock::new(|| {
    assistant_skill(
        "vesper-ui-composition",
        "Read before writing a fenced `ui` reply when you want worked examples: free-form Box, Card, Section, Text, Quote and Badge layouts, interactive State and controls, weather, albums, charts, timelines, diagrams, maps, itineraries, and the picture templates (Subject, Gallery, List, Shelf, People, Compare, Mention) with image kinds. Smaller than vesper-visual-blocks.",
        include_str!("../../../../../protocol/composable_replies.md"),
    )
});

pub static SKILL_KNOWLEDGE: LazyLock<Skill> = LazyLock::new(|| {
    assistant_skill(
        "vesper-knowledge",
        "Read before using Knowledge Bases (list_bases, query_base, create_base, update_base_properties), move_page/move_folder/delete_page/file_capture, page versions/reviews/controls, attach_file, suggest_links, or Obsidian import_vault.",
        ASSISTANT_KNOWLEDGE_DETAIL_SECTION,
    )
});

/// What the `vesper-workspace-tools` description names, each with the
/// optional feature it needs (`None`: always there).
const WORKSPACE_TOOL_SKILL_FAMILIES: [(&str, Option<OptionalFeature>); 12] = [
    ("Browser Co-Pilot", None),
    ("Deep Reader", Some(OptionalFeature::Reader)),
    ("FSRS flashcards", Some(OptionalFeature::Learning)),
    ("Calendar/Reminders/Places", None),
    ("Meeting Recordings", Some(OptionalFeature::Recorder)),
    ("Mail Client", None),
    ("Agent Eval Lab", Some(OptionalFeature::Evals)),
    ("Event Triggers", Some(OptionalFeature::Triggers)),
    ("GitHub PR Review Workbench", None),
    ("War Room", Some(OptionalFeature::WarRoom)),
    ("CodeGraph/Database Studio", None),
    ("Skill Curator", None),
];

/// The workspace tools playbook for a chat whose workspace has `off` off:
/// neither its description nor its body names them.
fn workspace_tools_skill(off: &[OptionalFeature]) -> Skill {
    let names: Vec<&str> = WORKSPACE_TOOL_SKILL_FAMILIES
        .iter()
        .filter(|(_, f)| feature_on(*f, off))
        .map(|(name, _)| *name)
        .collect();
    let listed = match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{}, or {last}", rest.join(", ")),
        Some((last, _)) => (*last).to_owned(),
        None => String::new(),
    };
    assistant_skill(
        "vesper-workspace-tools",
        &format!("Read before using {listed} tools."),
        &workspace_tools_section(off),
    )
}

/// The playbooks a chat gets as skills: `coding` is whether it may write
/// and run code, `workflows` whether its persona may build workflows, `svg`
/// whether it may draw SVG images, and `off` the optional features its
/// workspace turned off (their playbooks and mentions are left out).
pub fn assistant_skills(
    coding: bool,
    workflows: bool,
    svg: bool,
    off: &[OptionalFeature],
) -> Vec<Skill> {
    let mut out: Vec<Skill> = [
        &SKILL_CANVASES,
        &SKILL_CUSTOM_APPS,
        &SKILL_KNOWLEDGE,
        &SKILL_PDFS,
        &SKILL_PERSONA_CHARACTER,
    ]
    .into_iter()
    .map(|s| (**s).clone())
    .collect();
    out.push(rich_blocks_skill(off));
    out.extend([&SKILL_UI_COMPOSITION, &SKILL_VISUAL_BLOCKS].map(|s| (**s).clone()));
    out.push(workspace_tools_skill(off));
    if coding {
        out.extend(
            [
                &SKILL_PR_GATES,
                &SKILL_VIDEOS,
                &SKILL_AUDIO,
                &SKILL_PLAYGROUND,
            ]
            .map(|s| (**s).clone()),
        );
    }
    if workflows {
        out.push(workflow_editing_skill(off));
    }
    if svg {
        out.push((*SKILL_SVG_IMAGES).clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use regex::Regex;

    use super::super::assistant::ASSISTANT_RICH_REPLIES_SECTION;
    use super::*;

    /// The rich block kinds the macOS app draws (`ChatRichBlockKind`).
    const RICH_BLOCK_TAGS: [&str; 24] = [
        "run",
        "stacktrace",
        "changeset",
        "flame",
        "logs",
        "cron",
        "code-tour",
        "estimate",
        "decision",
        "positions",
        "palette",
        "gauge",
        "annotate",
        "ask",
        "quiz",
        "week",
        "workout",
        "recipe",
        "itinerary",
        "briefing",
        "statblock",
        "initiative",
        "handout",
        "scene",
    ];

    // Every chat can write every rich block: the playbook documents each
    // one with a working example, the skill that carries it is always
    // offered and its description names each, and the always-on core points
    // at that skill instead of repeating the list (layered instructions).
    #[test]
    fn agents_rich_blocks_playbook_documents_every_block() {
        let fence = Regex::new("(?s)```([a-z-]+)\n(.*?)\n```").unwrap();
        let mut examples: BTreeMap<&str, usize> = BTreeMap::new();
        for m in fence.captures_iter(RICH_BLOCKS_PLAYBOOK) {
            let (tag, body) = (m.get(1).unwrap().as_str(), m.get(2).unwrap().as_str());
            *examples.entry(tag).or_default() += 1;
            if body.trim().starts_with('{') {
                assert!(
                    serde_json::from_str::<serde_json::Value>(body).is_ok(),
                    "the {tag} example isn't valid JSON:\n{body}"
                );
            }
        }
        for tag in RICH_BLOCK_TAGS {
            assert!(
                examples.contains_key(tag),
                "the playbook has no {tag} example"
            );
            assert!(
                RICH_BLOCKS_PLAYBOOK.contains(&format!("#### {tag}:")),
                "the playbook has no {tag} section"
            );
            assert!(
                SKILL_RICH_BLOCKS.description.contains(&format!(" {tag}")),
                "the skill's description doesn't name {tag}"
            );
        }
        assert!(
            ASSISTANT_RICH_REPLIES_SECTION.contains(&format!("`{}`", SKILL_RICH_BLOCKS.name)),
            "the always-on Richer replies section doesn't point at the rich-blocks skill"
        );
        for tag in examples.keys() {
            assert!(
                RICH_BLOCK_TAGS.contains(tag),
                "the playbook documents {tag}, which the app doesn't draw"
            );
        }
    }

    // With Flashcards and Learn off, a quiz isn't tied to saved cards; the
    // sentence that says so must still be the playbook's, or it'd stay in.
    #[test]
    fn agents_rich_blocks_skill_drops_saved_cards_with_learning_off() {
        assert!(RICH_BLOCKS_PLAYBOOK.contains(QUIZ_SAVED_CARDS_SENTENCE));
        let on = rich_blocks_skill(&[OptionalFeature::Recorder]);
        assert!(on.body.contains("create_retention_cards"));
        let off = rich_blocks_skill(&[OptionalFeature::Learning]);
        assert!(!off.body.contains("retention_cards"), "{}", off.body);
        assert!(off.body.contains("#### quiz:"));
    }

    #[test]
    fn agents_rich_blocks_skill_is_offered_to_every_chat() {
        for (coding, workflows, svg) in [(false, false, false), (true, true, true)] {
            let found = assistant_skills(coding, workflows, svg, &[])
                .into_iter()
                .any(|s| s.name == "vesper-rich-blocks" && s.body == RICH_BLOCKS_PLAYBOOK.trim());
            assert!(
                found,
                "assistant_skills({coding}, {workflows}, {svg}) lacks the full vesper-rich-blocks playbook"
            );
        }
    }

    #[test]
    fn agents_assistant_skills_by_capability() {
        let names = |c, w, s| -> Vec<String> {
            assistant_skills(c, w, s, &[])
                .into_iter()
                .map(|k| k.name)
                .collect()
        };
        assert_eq!(
            names(false, false, false),
            [
                "vesper-canvases",
                "vesper-custom-apps",
                "vesper-knowledge",
                "vesper-pdfs",
                "vesper-persona-character",
                "vesper-rich-blocks",
                "vesper-ui-composition",
                "vesper-visual-blocks",
                "vesper-workspace-tools",
            ]
        );
        assert_eq!(
            names(true, true, true)[9..],
            [
                "vesper-pr-gates",
                "vesper-videos",
                "vesper-audio",
                "vesper-playground",
                "vesper-workflow-editing",
                "vesper-svg-images"
            ]
        );
        // Every skill passes agentdef's own validation.
        let mut spec = super::super::service::default_spec();
        spec.skills = assistant_skills(true, true, true, &[]);
        spec.normalize().unwrap();
    }
}
