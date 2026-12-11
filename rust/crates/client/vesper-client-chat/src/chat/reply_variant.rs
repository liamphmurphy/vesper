//! Regenerated assistant reply variant key, displayed-id, and list/index resolution
//! (`ChatReplyVariantLogic.swift`).

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatReplyVariant {
    pub id: String,
    pub body_md: String,
    pub model: Option<String>,
    pub harness: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatReplyVariantSelection {
    pub items: Vec<CcChatReplyVariant>,
    pub active_index: i64,
}

#[uniffi::export]
pub fn cc_chat_reply_variant_turn_key(chat_id: String, user_message_id: String) -> String {
    format!("{chat_id}::{user_message_id}")
}

#[uniffi::export]
pub fn cc_chat_reply_variant_displayed_id(
    message_id: String,
    variants: Vec<CcChatReplyVariant>,
    active_index: i64,
) -> String {
    if active_index >= 0
        && let Some(item) = variants.get(active_index as usize)
    {
        return item.id.clone();
    }
    message_id
}

#[uniffi::export]
pub fn cc_chat_reply_variant_archive(
    mut existing: Vec<CcChatReplyVariant>,
    reply: CcChatReplyVariant,
) -> Vec<CcChatReplyVariant> {
    if !existing.iter().any(|item| item.id == reply.id) {
        existing.push(reply);
    }
    existing
}

#[uniffi::export]
pub fn cc_chat_reply_variant_resolve(
    archived: Vec<CcChatReplyVariant>,
    live_reply: CcChatReplyVariant,
    selected_index: Option<i64>,
) -> CcChatReplyVariantSelection {
    let mut items: Vec<CcChatReplyVariant> = archived
        .into_iter()
        .filter(|item| item.id != live_reply.id)
        .collect();
    items.push(live_reply);
    let default_idx = (items.len() - 1) as i64;
    let selected = selected_index.unwrap_or(default_idx);
    let clamped = selected.clamp(0, default_idx);
    CcChatReplyVariantSelection {
        items,
        active_index: clamped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variant(id: &str, body: &str) -> CcChatReplyVariant {
        CcChatReplyVariant {
            id: id.into(),
            body_md: body.into(),
            model: None,
            harness: None,
            created_at: String::new(),
        }
    }

    #[test]
    fn displayed_id_follows_valid_index_or_falls_back() {
        let list = vec![variant("m1", "First"), variant("m2", "Second")];
        assert_eq!(
            cc_chat_reply_variant_displayed_id("m2".into(), list.clone(), 0),
            "m1"
        );
        assert_eq!(
            cc_chat_reply_variant_displayed_id("m2".into(), list, 5),
            "m2"
        );
    }

    #[test]
    fn archive_deduplicates_and_resolve_clamps() {
        let v1 = variant("m1", "First");
        let v2 = variant("m2", "Second");
        let archived = cc_chat_reply_variant_archive(vec![], v1.clone());
        let archived = cc_chat_reply_variant_archive(archived, v1);
        assert_eq!(archived.len(), 1);

        let res = cc_chat_reply_variant_resolve(archived, v2, None);
        assert_eq!(res.items.len(), 2);
        assert_eq!(res.active_index, 1);
    }
}
