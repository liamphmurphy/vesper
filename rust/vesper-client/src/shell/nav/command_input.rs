//! Shared command-input record for routing `NativeCommand` nav events in Rust.

/// Flat projection of `NativeCommand` nav variants (`navAction`, `navPicker`, `navFilter`, `navSearch`, `navActivate`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavCommandInput {
    /// `"navAction"`, `"navPicker"`, `"navFilter"`, `"navSearch"`, `"navActivate"`, or `"other"`.
    pub kind: String,
    pub nav_id: String,
    /// `actionId` / `pickerId` / `filterId` / `searchId` / `itemId` (for `navActivate`).
    pub target_id: String,
    /// `itemId` (for `navAction`) or `value` (for `navPicker` / `navFilter` / `navSearch`).
    pub value: Option<String>,
    /// `menuItemId` (for `navAction`).
    pub menu_item_id: Option<String>,
    /// `newTab` (for `navActivate`).
    pub new_tab: bool,
}
