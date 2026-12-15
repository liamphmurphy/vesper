//! Composer context-chip rules: identity key, SF Symbol, which workspace-search kinds can be
//! pinned, and the add/dedupe cap (`ChatComposerLogic.swift`).

const MAX_CONTEXT_REFS: usize = 20;

/// Stable identity of a chip: kind, then the ref it points at (or its label), then the anchor.
#[uniffi::export]
pub fn cc_chat_context_chip_key(
    kind: String,
    label: String,
    ref_id: Option<String>,
    ref_key: Option<String>,
    anchor: Option<String>,
) -> String {
    let target = ref_id.or(ref_key).unwrap_or(label);
    format!("{kind}:{target}:{}", anchor.unwrap_or_default())
}

#[uniffi::export]
pub fn cc_chat_context_chip_symbol(kind: String) -> String {
    match kind.as_str() {
        "page" | "knowledgePage" => "doc.text",
        "knowledgeFolder" => "folder",
        "recording" => "waveform",
        "mail" => "envelope",
        "calendar" => "calendar",
        "annotation" => "highlighter",
        "sheet" => "tablecells",
        "canvas" => "rectangle.on.rectangle",
        "section" => "number",
        _ => "doc.richtext",
    }
    .into()
}

/// The chip kind a workspace-search result of `search_kind` attaches as, if it can be attached.
#[uniffi::export]
pub fn cc_chat_context_chip_kind_for_search(search_kind: String) -> Option<String> {
    matches!(
        search_kind.as_str(),
        "page" | "recording" | "mail" | "calendar" | "annotation" | "sheet"
    )
    .then_some(search_kind)
}

/// Whether a chip with `key` may be added to a composer already holding `existing_keys`.
#[uniffi::export]
pub fn cc_chat_context_can_add_chip(existing_keys: Vec<String>, key: String) -> bool {
    existing_keys.len() < MAX_CONTEXT_REFS && !existing_keys.contains(&key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_prefers_ref_id_then_ref_key_then_label() {
        let k = |id: Option<&str>, rk: Option<&str>, a: Option<&str>| {
            cc_chat_context_chip_key(
                "page".into(),
                "Label".into(),
                id.map(Into::into),
                rk.map(Into::into),
                a.map(Into::into),
            )
        };
        assert_eq!(k(Some("1"), Some("p"), None), "page:1:");
        assert_eq!(k(None, Some("p"), Some("a")), "page:p:a");
        assert_eq!(k(None, None, None), "page:Label:");
    }

    #[test]
    fn only_attachable_search_kinds_map() {
        assert_eq!(
            cc_chat_context_chip_kind_for_search("mail".into()).as_deref(),
            Some("mail")
        );
        assert_eq!(cc_chat_context_chip_kind_for_search("task".into()), None);
    }

    #[test]
    fn add_rejects_duplicates_and_the_cap() {
        assert!(cc_chat_context_can_add_chip(vec!["a".into()], "b".into()));
        assert!(!cc_chat_context_can_add_chip(vec!["a".into()], "a".into()));
        let full: Vec<String> = (0..MAX_CONTEXT_REFS).map(|i| i.to_string()).collect();
        assert!(!cc_chat_context_can_add_chip(full, "new".into()));
    }

    #[test]
    fn symbols_cover_kinds() {
        assert_eq!(
            cc_chat_context_chip_symbol("knowledgeFolder".into()),
            "folder"
        );
        assert_eq!(
            cc_chat_context_chip_symbol("artifact".into()),
            "doc.richtext"
        );
        assert_eq!(cc_chat_context_chip_symbol("page".into()), "doc.text");
    }
}
