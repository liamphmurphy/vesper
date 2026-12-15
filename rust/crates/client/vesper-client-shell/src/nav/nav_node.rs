//! Navigator row built in Rust and handed to Swift as one record, so each sidebar builder
//! (spaces, onboarding) returns a tree instead of assembling `NavItem`s field by field.

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavNodeAvatar {
    pub initials: String,
    pub color: Option<String>,
    pub image_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, uniffi::Record)]
pub struct ShNavNode {
    pub id: String,
    pub title: String,
    #[uniffi(default = None)]
    pub subtitle: Option<String>,
    #[uniffi(default = None)]
    pub icon: Option<String>,
    #[uniffi(default = None)]
    pub avatar: Option<ShNavNodeAvatar>,
    #[uniffi(default = None)]
    pub badge_text: Option<String>,
    #[uniffi(default = None)]
    pub badge_tone: Option<String>,
    #[uniffi(default = None)]
    pub status_tone: Option<String>,
    #[uniffi(default = None)]
    pub trailing: Option<String>,
    #[uniffi(default = None)]
    pub href: Option<String>,
    #[uniffi(default = None)]
    pub children: Option<Vec<ShNavNode>>,
    #[uniffi(default = None)]
    pub expanded: Option<bool>,
    #[uniffi(default = None)]
    pub disabled: Option<bool>,
    /// Row carries the single "Open in New Tab" context-menu entry.
    #[uniffi(default = false)]
    pub open_in_new_tab: bool,
}
