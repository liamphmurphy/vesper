//! Optional features: built-in tools a workspace turns on in Settings →
//! Features (`workspaces.enabled_features`). A feature that is off leaves
//! the desktop's sidebar, its MCP tools leave every harness's tool list, and
//! its guidance leaves the prompt, so a chat neither sees nor pays for it.
//! Its data, and anything it already runs (a trigger, a folder sync), stays.
//!
//! This catalog is the one list: the server's tool filter, the prompt, the
//! migration's CHECK constraint and the desktop's Settings pane (through
//! `GET /features`) all read it.

use super::Resolved;

/// A built-in feature a workspace can turn off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OptionalFeature {
    Reader,
    Learning,
    Recorder,
    HttpClient,
    Triggers,
    FolderSync,
    WarRoom,
    Clusters,
    Evals,
}

impl OptionalFeature {
    /// Every optional feature, in the order Settings lists them.
    pub const ALL: [Self; 9] = [
        Self::Reader,
        Self::Learning,
        Self::Recorder,
        Self::HttpClient,
        Self::Triggers,
        Self::FolderSync,
        Self::WarRoom,
        Self::Clusters,
        Self::Evals,
    ];

    /// The stable key stored in `workspaces.enabled_features` and sent over
    /// the API.
    pub fn key(self) -> &'static str {
        match self {
            Self::Reader => "reader",
            Self::Learning => "learning",
            Self::Recorder => "recorder",
            Self::HttpClient => "http",
            Self::Triggers => "triggers",
            Self::FolderSync => "folder_sync",
            Self::WarRoom => "war_room",
            Self::Clusters => "clusters",
            Self::Evals => "evals",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.key() == key)
    }

    /// What Settings calls it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Reader => "Reader",
            Self::Learning => "Flashcards and Learn",
            Self::Recorder => "Recorder",
            Self::HttpClient => "HTTP Client",
            Self::Triggers => "Event triggers",
            Self::FolderSync => "Folder sync",
            Self::WarRoom => "War Room",
            Self::Clusters => "Clusters",
            Self::Evals => "Eval Studio",
        }
    }

    /// One line on what the person gets when it's on.
    pub fn description(self) -> &'static str {
        match self {
            Self::Reader => "Highlights, margin notes and bookmarks on PDFs, articles and videos.",
            Self::Learning => "Flashcards with spaced-repetition review, and Learn courses.",
            Self::Recorder => "Meeting and audio recordings, transcripts and live meeting notes.",
            Self::HttpClient => "Saved HTTP requests for trying out APIs.",
            Self::Triggers => {
                "Start workflows when mail, the calendar, a recording or a webhook changes."
            }
            Self::FolderSync => "Keep a folder on your Mac in sync with Knowledge.",
            Self::WarRoom => {
                "Blind position papers, a red-team round and a synthesis for a hard question."
            }
            Self::Clusters => "Read-only snapshots of your Kubernetes clusters.",
            Self::Evals => "Eval suites that compare prompts across harnesses and models.",
        }
    }

    /// The MCP tools only this feature uses. They leave a chat's tool list
    /// while the feature is off.
    pub fn tools(self) -> &'static [&'static str] {
        match self {
            Self::Reader => &["list_reader_annotations", "create_reader_annotation"],
            Self::Learning => &[
                "list_retention_cards",
                "create_retention_cards",
                "record_retention_review",
                "create_learning_module",
                "list_learning_modules",
                "get_learning_progress",
            ],
            Self::Recorder => &[
                "list_recordings",
                "read_recording",
                "search_transcripts",
                "update_recording_notes",
                "get_live_meeting_context",
                "append_meeting_note",
                "match_meeting_speakers",
                "extract_meeting_commitments",
            ],
            Self::HttpClient => &[
                "http_list_workspaces",
                "http_get_workspace",
                "http_save_request",
                "http_run_request",
            ],
            Self::Triggers => &["list_triggers", "propose_trigger", "test_trigger"],
            Self::FolderSync => &["list_folder_syncs", "sync_folder_now"],
            Self::WarRoom => &["start_war_room", "get_war_room_synthesis"],
            Self::Clusters => &["k8s_snapshot"],
            Self::Evals => &[
                "list_eval_suites",
                "create_eval_suite",
                "run_eval",
                "compare_eval_runs",
            ],
        }
    }

    /// The feature that owns MCP tool `name`, if any.
    pub fn of_tool(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.tools().contains(&name))
    }
}

/// ("reader,war_room") the optional features a chat's workspace has turned
/// off, by key. Vesper sets it on every chat spec; a spec without it (an
/// older segment, a run that isn't a chat) has every feature on.
pub const OPTION_FEATURES_OFF: &str = "features_off";

/// The value of [`OPTION_FEATURES_OFF`] for a workspace with `enabled` on:
/// every other feature, in catalog order. Empty when every feature is on.
pub fn features_off_option(enabled: &[OptionalFeature]) -> String {
    OptionalFeature::ALL
        .into_iter()
        .filter(|f| !enabled.contains(f))
        .map(OptionalFeature::key)
        .collect::<Vec<_>>()
        .join(",")
}

/// The optional features `spec`'s workspace has off. Unknown keys are
/// ignored, so a spec frozen by a newer Vesper still reads.
pub fn features_off(spec: &Resolved) -> Vec<OptionalFeature> {
    spec.option(OPTION_FEATURES_OFF)
        .split(',')
        .filter_map(|k| OptionalFeature::parse(k.trim()))
        .collect()
}

/// Whether `spec`'s workspace has turned off the feature that owns tool
/// `name`. Tools no optional feature owns are never off.
pub fn tool_off(spec: &Resolved, name: &str) -> bool {
    OptionalFeature::of_tool(name).is_some_and(|f| features_off(spec).contains(&f))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, HashSet};

    fn spec_with(off: &str) -> Resolved {
        let mut r = Resolved::default();
        let mut opts = BTreeMap::new();
        opts.insert(OPTION_FEATURES_OFF.to_owned(), off.to_owned());
        r.harness_options = opts;
        r
    }

    #[test]
    fn keys_round_trip_and_are_unique() {
        let mut seen = HashSet::new();
        for f in OptionalFeature::ALL {
            assert_eq!(OptionalFeature::parse(f.key()), Some(f));
            assert!(seen.insert(f.key()), "duplicate key {}", f.key());
            assert!(!f.name().is_empty() && !f.description().is_empty());
            assert!(!f.tools().is_empty(), "{} owns no tools", f.key());
        }
    }

    #[test]
    fn each_tool_belongs_to_one_feature() {
        let mut owner = BTreeMap::new();
        for f in OptionalFeature::ALL {
            for t in f.tools() {
                assert!(owner.insert(*t, f).is_none(), "{t} is in two features");
            }
        }
    }

    #[test]
    fn the_option_lists_what_is_off() {
        assert_eq!(
            features_off_option(&[]),
            "reader,learning,recorder,http,triggers,folder_sync,war_room,clusters,evals"
        );
        assert_eq!(features_off_option(&OptionalFeature::ALL), "");
        let off = features_off_option(&[OptionalFeature::Evals, OptionalFeature::Reader]);
        assert_eq!(
            off,
            "learning,recorder,http,triggers,folder_sync,war_room,clusters"
        );
        let spec = spec_with(&off);
        assert!(tool_off(&spec, "start_war_room"));
        assert!(!tool_off(&spec, "run_eval"));
        assert!(!tool_off(&spec, "list_reader_annotations"));
        assert!(
            !tool_off(&spec, "search_knowledge"),
            "core tools are never off"
        );
    }

    #[test]
    fn a_spec_without_the_option_has_everything_on() {
        let spec = Resolved::default();
        assert!(features_off(&spec).is_empty());
        assert!(!tool_off(&spec, "k8s_snapshot"));
        // Keys this Vesper doesn't know are skipped, not misread.
        assert_eq!(
            features_off(&spec_with("slides, war_room")),
            [OptionalFeature::WarRoom]
        );
    }
}
