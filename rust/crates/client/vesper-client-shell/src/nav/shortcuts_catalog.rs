//! Keyboard shortcuts reference catalog and filtering (`ShortcutsCatalog.swift`).

/// One keyboard shortcut entry.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavShortcutEntry {
    pub section_id: String,
    pub label: String,
    pub keys: Vec<String>,
}

/// One section of keyboard shortcuts.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavShortcutSection {
    pub title: String,
    pub items: Vec<ShNavShortcutEntry>,
}
