//! Bounded window-level toast HUD queue logic (`ToastQueueLogic.swift`).

/// Serializable toast model.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavToastItem {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub tone: String,
    pub action_label: Option<String>,
    pub duration_ms: i64,
}

/// Result of upserting a toast into the visible queue.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavToastUpsertResult {
    pub visible: Vec<ShNavToastItem>,
    pub evicted: Vec<ShNavToastItem>,
}

/// Result of removing a toast by id.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavToastRemoveResult {
    pub visible: Vec<ShNavToastItem>,
    pub removed: Option<ShNavToastItem>,
}

/// Inserts or updates a toast by `id`, bounding visible items to `max_visible` (at least 1).
#[uniffi::export]
pub fn sh_nav_toast_upsert(
    item: ShNavToastItem,
    mut existing: Vec<ShNavToastItem>,
    max_visible: i64,
) -> ShNavToastUpsertResult {
    let limit = max_visible.max(1) as usize;
    if let Some(pos) = existing.iter().position(|t| t.id == item.id) {
        existing[pos] = item;
    } else {
        existing.push(item);
    }
    let mut evicted = Vec::new();
    if existing.len() > limit {
        let overflow = existing.len() - limit;
        evicted = existing.drain(0..overflow).collect();
    }
    ShNavToastUpsertResult {
        visible: existing,
        evicted,
    }
}

/// Removes a toast by `id` if present.
#[uniffi::export]
pub fn sh_nav_toast_remove(
    id: String,
    mut existing: Vec<ShNavToastItem>,
) -> ShNavToastRemoveResult {
    let removed = existing
        .iter()
        .position(|t| t.id == id)
        .map(|pos| existing.remove(pos));
    ShNavToastRemoveResult {
        visible: existing,
        removed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toast(id: &str) -> ShNavToastItem {
        ShNavToastItem {
            id: id.into(),
            title: id.into(),
            description: None,
            tone: "neutral".into(),
            action_label: None,
            duration_ms: 4500,
        }
    }

    #[test]
    fn upsert_evicts_oldest_and_updates_in_place() {
        let r1 = sh_nav_toast_upsert(toast("a"), vec![], 2);
        let r2 = sh_nav_toast_upsert(toast("b"), r1.visible, 2);
        let r3 = sh_nav_toast_upsert(toast("c"), r2.visible, 2);
        assert_eq!(r3.visible.len(), 2);
        assert_eq!(r3.visible[0].id, "b");
        assert_eq!(r3.evicted.len(), 1);
        assert_eq!(r3.evicted[0].id, "a");

        let rem = sh_nav_toast_remove("b".into(), r3.visible);
        assert_eq!(rem.removed.unwrap().id, "b");
        assert_eq!(rem.visible.len(), 1);
    }
}
