//! Native bridge protocol v1 (`Bridge/Protocol.swift`) validated against
//! `protocol/native-bridge/page-messages.json` and `protocol/native-bridge/native-commands.json`.

use std::collections::HashMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use super::common::{APPS_HOME_RESERVED_SLUGS, ShBrError, validate_slug_with_reserved};

pub const NATIVE_PROTOCOL_VERSION: i64 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    Neutral,
    Accent,
    Done,
    Human,
    Blocked,
    Warning,
    Danger,
}

impl<'de> Deserialize<'de> for Tone {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.as_str() {
            "neutral" => Self::Neutral,
            "accent" => Self::Accent,
            "done" => Self::Done,
            "human" => Self::Human,
            "blocked" => Self::Blocked,
            "warning" => Self::Warning,
            "danger" => Self::Danger,
            _ => Self::Neutral,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ColorMode {
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppearanceMode {
    System,
    Dark,
    Light,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuItem {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub separator: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destructive: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<MenuItem>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Avatar {
    pub initials: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavBadge {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavItem {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<Avatar>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge: Option<NavBadge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Tone>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trailing: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<NavItem>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expanded: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_menu: Option<Vec<MenuItem>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavAction {
    pub id: String,
    pub label: String,
    pub icon: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub menu: Option<Vec<MenuItem>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shows_label: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavSection {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub items: Vec<NavItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actions: Option<Vec<NavAction>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collapsible: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collapsed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge: Option<NavBadge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub empty_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavPickerOption {
    pub value: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavPicker {
    pub id: String,
    pub value: String,
    pub options: Vec<NavPickerOption>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavFilterOption {
    pub value: String,
    pub label: String,
    pub checked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavFilterMenu {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub options: Vec<NavFilterOption>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub multiple: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavSearch {
    pub id: String,
    pub placeholder: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavModel {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actions: Option<Vec<NavAction>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picker: Option<NavPicker>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filters: Option<Vec<NavFilterMenu>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search: Option<NavSearch>,
    pub sections: Vec<NavSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AreaId {
    Home,
    Chat,
    Spaces,
    Knowledge,
    Library,
    Browser,
    Apps,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AreaBadge {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellArea {
    pub id: AreaId,
    pub label: String,
    pub icon: String,
    pub href: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge: Option<AreaBadge>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellApp {
    pub id: String,
    pub label: String,
    pub icon: String,
    pub href: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellModel {
    pub areas: Vec<ShellArea>,
    pub apps: Vec<ShellApp>,
    pub current_area: Option<AreaId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolbarItemKind {
    Button,
    Menu,
    Toggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolbarPlacement {
    Leading,
    Trailing,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolbarItem {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub kind: ToolbarItemKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub menu: Option<Vec<MenuItem>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shows_label: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<Avatar>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<ToolbarPlacement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RailCharacter {
    pub harness: String,
    pub working: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageTone {
    Normal,
    Warn,
    Limited,
}

impl<'de> Deserialize<'de> for UsageTone {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.as_str() {
            "normal" => Self::Normal,
            "warn" => Self::Warn,
            "limited" => Self::Limited,
            _ => Self::Normal,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RailUsage {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fraction: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone: Option<UsageTone>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub footnote: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RailItemKind {
    Button,
    NeedsYou,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RailItem {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<Avatar>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge: Option<AreaBadge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Tone>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<RailItemKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub menu: Option<Vec<MenuItem>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub character: Option<RailCharacter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Vec<RailUsage>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RailModel {
    #[serde(default)]
    pub top: Vec<RailItem>,
    #[serde(default)]
    pub middle: Vec<RailItem>,
    #[serde(default)]
    pub foot: Vec<RailItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionContext {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InspectorTabKind {
    Native,
    Companion,
    Panel,
    Web,
}

impl<'de> Deserialize<'de> for InspectorTabKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.as_str() {
            "native" => Self::Native,
            "companion" => Self::Companion,
            "panel" => Self::Panel,
            "web" => Self::Web,
            _ => Self::Web,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InspectorWidth {
    Regular,
    Wide,
    Max,
}

impl<'de> Deserialize<'de> for InspectorWidth {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.as_str() {
            "regular" => Self::Regular,
            "wide" => Self::Wide,
            "max" => Self::Max,
            _ => Self::Regular,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorPanelSpec {
    pub kind: String,
    pub key: String,
    pub props_json: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorPanelContext {
    pub active: Option<InspectorPanelSpec>,
    pub keep_keys: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorOption {
    pub value: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorAction {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destructive: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub menu: Option<Vec<MenuItem>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorChip {
    pub id: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removable: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectorStepState {
    Done,
    Current,
    Pending,
    Failed,
    NeedsHuman,
}

impl<'de> Deserialize<'de> for InspectorStepState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.as_str() {
            "done" => Self::Done,
            "current" => Self::Current,
            "pending" => Self::Pending,
            "failed" => Self::Failed,
            "needs_human" => Self::NeedsHuman,
            _ => Self::Pending,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorStep {
    pub id: String,
    pub text: String,
    pub state: InspectorStepState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interactive: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorBarPoint {
    pub label: String,
    pub value: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secondary: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InspectorItemKind {
    Fact,
    Picker,
    Segmented,
    Toggle,
    Text,
    Checklist,
    Progress,
    Chips,
    List,
    Actions,
    Note,
    Chart,
}

impl<'de> Deserialize<'de> for InspectorItemKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.as_str() {
            "fact" => Self::Fact,
            "picker" => Self::Picker,
            "segmented" => Self::Segmented,
            "toggle" => Self::Toggle,
            "text" => Self::Text,
            "checklist" => Self::Checklist,
            "progress" => Self::Progress,
            "chips" => Self::Chips,
            "list" => Self::List,
            "actions" => Self::Actions,
            "note" => Self::Note,
            "chart" => Self::Chart,
            _ => Self::Note,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorItem {
    pub id: String,
    pub kind: InspectorItemKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mono: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub multiline: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fraction: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge: Option<NavBadge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<InspectorOption>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<InspectorStep>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chips: Option<Vec<InspectorChip>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<NavItem>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actions: Option<Vec<InspectorAction>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub menu: Option<Vec<MenuItem>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub points: Option<Vec<InspectorBarPoint>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorSection {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aside: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collapsible: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collapsed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge: Option<NavBadge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub empty_text: Option<String>,
    pub items: Vec<InspectorItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorTab {
    pub id: String,
    pub label: String,
    pub icon: String,
    pub kind: InspectorTabKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<InspectorWidth>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub busy: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unread: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge: Option<NavBadge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header_actions: Option<Vec<InspectorAction>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<InspectorSection>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub empty_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel: Option<InspectorPanelSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorModel {
    pub id: String,
    pub open: bool,
    pub active_tab_id: String,
    pub tabs: Vec<InspectorTab>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub companion: Option<CompanionContext>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalScope {
    RunApprovals,
    PushRequests,
    ConnectorApprovals,
    SecretApprovals,
    VmCapabilities,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ToastTone {
    Neutral,
    Success,
    Error,
}

impl<'de> Deserialize<'de> for ToastTone {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.as_str() {
            "neutral" => Self::Neutral,
            "success" => Self::Success,
            "error" => Self::Error,
            _ => Self::Neutral,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToastEventKind {
    Action,
    Dismissed,
    Timeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CommandPaletteScope {
    All,
    Page,
    Knowledge,
    Type,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandPaletteRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<CommandPaletteScope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_agent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickLookItem {
    pub url: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShellCommandName {
    OpenCommandMenu,
    NewChat,
    ToggleCompanion,
    ShowShortcuts,
    Find,
    FocusContent,
}

/// Page → shell message (protocol version 1).
#[derive(Debug, Clone, PartialEq)]
pub enum PageMessage {
    Ready {
        path: String,
    },
    Route {
        path: String,
        area: Option<AreaId>,
    },
    Title {
        title: String,
        subtitle: Option<String>,
        menu: Option<Vec<MenuItem>>,
    },
    Rail(Option<RailModel>),
    Inspector(Option<InspectorModel>),
    PanelEvent {
        tab_id: String,
        event: String,
        payload_json: Option<String>,
    },
    OpenInMain {
        path: String,
        new_tab: bool,
    },
    Shell(ShellModel),
    Navigator(Option<NavModel>),
    NavigatorFallback {
        active: bool,
    },
    SidebarHidden(bool),
    Toolbar(Vec<ToolbarItem>),
    Appearance {
        mode: ColorMode,
        background: Option<String>,
        tokens: Option<HashMap<String, String>>,
        text_size: Option<String>,
    },
    ConfirmApproval {
        request_id: String,
        scope: ApprovalScope,
    },
    OpenWorkspaceMenu {
        request_id: String,
        folder: String,
    },
    ContextMenu {
        request_id: String,
        items: Vec<MenuItem>,
        x: f64,
        y: f64,
    },
    Confirm {
        request_id: String,
        title: String,
        body: Option<String>,
        confirm_label: String,
        cancel_label: Option<String>,
        destructive: bool,
    },
    Prompt {
        request_id: String,
        title: String,
        body: Option<String>,
        label: Option<String>,
        value: Option<String>,
        placeholder: Option<String>,
        confirm_label: String,
        cancel_label: Option<String>,
        max_length: Option<i64>,
    },
    ToastShow {
        id: String,
        title: String,
        description: Option<String>,
        tone: ToastTone,
        action_label: Option<String>,
        duration_ms: i64,
    },
    ToastDismiss {
        id: String,
    },
    ShowShortcuts,
    CommandPaletteOpen {
        request: Option<CommandPaletteRequest>,
    },
    CommandPaletteClose,
    QuickLook {
        items: Vec<QuickLookItem>,
        index: Option<i64>,
    },
    OpenCustomAppWindow {
        slug: String,
    },
}

fn req_field<T: for<'de> Deserialize<'de>>(
    obj: &Map<String, Value>,
    key: &str,
) -> Result<T, ShBrError> {
    let val = obj.get(key).ok_or_else(|| ShBrError::Malformed {
        message: format!("missing field {key}"),
    })?;
    serde_json::from_value(val.clone()).map_err(|e| ShBrError::Malformed {
        message: format!("invalid field {key}: {e}"),
    })
}

fn opt_field<T: for<'de> Deserialize<'de>>(
    obj: &Map<String, Value>,
    key: &str,
) -> Result<Option<T>, ShBrError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => {
            serde_json::from_value(val.clone())
                .map(Some)
                .map_err(|e| ShBrError::Malformed {
                    message: format!("invalid field {key}: {e}"),
                })
        }
    }
}

pub fn decode_page_message(json: &str) -> Result<PageMessage, ShBrError> {
    let val: Value = serde_json::from_str(json).map_err(|e| ShBrError::Malformed {
        message: format!("invalid JSON: {e}"),
    })?;
    decode_page_message_value(&val)
}

pub fn decode_page_message_value(val: &Value) -> Result<PageMessage, ShBrError> {
    let obj = val.as_object().ok_or_else(|| ShBrError::Malformed {
        message: "not a JSON object".to_string(),
    })?;
    let v: i64 = req_field(obj, "v")?;
    if v != NATIVE_PROTOCOL_VERSION {
        return Err(ShBrError::Malformed {
            message: format!("unsupported protocol version {v}"),
        });
    }
    let msg_type: String = req_field(obj, "type")?;
    match msg_type.as_str() {
        "ready" => Ok(PageMessage::Ready {
            path: req_field(obj, "path")?,
        }),
        "route" => Ok(PageMessage::Route {
            path: req_field(obj, "path")?,
            area: opt_field(obj, "area")?,
        }),
        "title" => Ok(PageMessage::Title {
            title: req_field(obj, "title")?,
            subtitle: opt_field(obj, "subtitle")?,
            menu: opt_field(obj, "menu")?,
        }),
        "rail" => Ok(PageMessage::Rail(opt_field(obj, "model")?)),
        "inspector" => Ok(PageMessage::Inspector(opt_field(obj, "model")?)),
        "panel.event" => Ok(PageMessage::PanelEvent {
            tab_id: req_field(obj, "tabId")?,
            event: req_field(obj, "event")?,
            payload_json: opt_field(obj, "payloadJson")?,
        }),
        "openInMain" => Ok(PageMessage::OpenInMain {
            path: req_field(obj, "path")?,
            new_tab: opt_field(obj, "newTab")?.unwrap_or(false),
        }),
        "shell" => Ok(PageMessage::Shell(req_field(obj, "model")?)),
        "navigator" => Ok(PageMessage::Navigator(opt_field(obj, "model")?)),
        "navigatorFallback" => Ok(PageMessage::NavigatorFallback {
            active: req_field(obj, "active")?,
        }),
        "sidebarHidden" => Ok(PageMessage::SidebarHidden(req_field(obj, "hidden")?)),
        "toolbar" => Ok(PageMessage::Toolbar(req_field(obj, "items")?)),
        "appearance" => Ok(PageMessage::Appearance {
            mode: req_field(obj, "mode")?,
            background: opt_field(obj, "background")?,
            tokens: opt_field(obj, "tokens")?,
            text_size: opt_field(obj, "textSize")?,
        }),
        "confirmApproval" => Ok(PageMessage::ConfirmApproval {
            request_id: req_field(obj, "requestId")?,
            scope: req_field(obj, "scope")?,
        }),
        "openWorkspaceMenu" => Ok(PageMessage::OpenWorkspaceMenu {
            request_id: req_field(obj, "requestId")?,
            folder: req_field(obj, "folder")?,
        }),
        "contextMenu" => Ok(PageMessage::ContextMenu {
            request_id: req_field(obj, "requestId")?,
            items: req_field(obj, "items")?,
            x: req_field(obj, "x")?,
            y: req_field(obj, "y")?,
        }),
        "confirm" => Ok(PageMessage::Confirm {
            request_id: req_field(obj, "requestId")?,
            title: req_field(obj, "title")?,
            body: opt_field(obj, "body")?,
            confirm_label: req_field(obj, "confirmLabel")?,
            cancel_label: opt_field(obj, "cancelLabel")?,
            destructive: opt_field(obj, "destructive")?.unwrap_or(true),
        }),
        "prompt" => Ok(PageMessage::Prompt {
            request_id: req_field(obj, "requestId")?,
            title: req_field(obj, "title")?,
            body: opt_field(obj, "body")?,
            label: opt_field(obj, "label")?,
            value: opt_field(obj, "value")?,
            placeholder: opt_field(obj, "placeholder")?,
            confirm_label: req_field(obj, "confirmLabel")?,
            cancel_label: opt_field(obj, "cancelLabel")?,
            max_length: opt_field(obj, "maxLength")?,
        }),
        "toast.show" => Ok(PageMessage::ToastShow {
            id: req_field(obj, "id")?,
            title: req_field(obj, "title")?,
            description: opt_field(obj, "description")?,
            tone: req_field(obj, "tone")?,
            action_label: opt_field(obj, "actionLabel")?,
            duration_ms: req_field(obj, "durationMs")?,
        }),
        "toast.dismiss" => Ok(PageMessage::ToastDismiss {
            id: req_field(obj, "id")?,
        }),
        "showShortcuts" => Ok(PageMessage::ShowShortcuts),
        "commandPalette.open" => Ok(PageMessage::CommandPaletteOpen {
            request: opt_field(obj, "request")?,
        }),
        "commandPalette.close" => Ok(PageMessage::CommandPaletteClose),
        "quickLook" => Ok(PageMessage::QuickLook {
            items: req_field(obj, "items")?,
            index: opt_field(obj, "index")?,
        }),
        "openCustomAppWindow" => {
            let slug: String = req_field(obj, "slug")?;
            if validate_slug_with_reserved(&slug, APPS_HOME_RESERVED_SLUGS).is_some() {
                return Err(ShBrError::Malformed {
                    message: format!("invalid custom app slug {slug}"),
                });
            }
            Ok(PageMessage::OpenCustomAppWindow { slug })
        }
        other => Err(ShBrError::Malformed {
            message: format!("unknown page message type {other}"),
        }),
    }
}

/// Shell → page command (protocol version 1).
#[derive(Debug, Clone, PartialEq)]
pub enum NativeCommand {
    Navigate {
        path: String,
    },
    NavActivate {
        navigator_id: String,
        item_id: String,
        new_tab: bool,
    },
    NavAction {
        navigator_id: String,
        action_id: String,
        item_id: Option<String>,
        menu_item_id: Option<String>,
    },
    NavPicker {
        navigator_id: String,
        picker_id: String,
        value: String,
    },
    NavFilter {
        navigator_id: String,
        filter_id: String,
        value: String,
        checked: bool,
    },
    NavSearch {
        navigator_id: String,
        search_id: String,
        value: String,
    },
    NavToggle {
        navigator_id: String,
        item_id: String,
        expanded: bool,
    },
    ToolbarAction {
        item_id: String,
        menu_item_id: Option<String>,
    },
    TitleAction {
        menu_item_id: String,
    },
    RailAction {
        item_id: String,
        menu_item_id: Option<String>,
    },
    InspectorVisibility {
        open: bool,
    },
    InspectorSelectTab {
        tab_id: String,
    },
    InspectorAction {
        tab_id: String,
        action_id: String,
        item_id: Option<String>,
        menu_item_id: Option<String>,
    },
    InspectorChange {
        tab_id: String,
        field_id: String,
        value: String,
    },
    InspectorToggle {
        tab_id: String,
        field_id: String,
        checked: bool,
    },
    CompanionContext(CompanionContext),
    PanelContext(InspectorPanelContext),
    PanelEvent {
        tab_id: String,
        event: String,
        payload_json: Option<String>,
    },
    Appearance {
        accent: String,
        mode: ColorMode,
        theme_pref: Option<AppearanceMode>,
        settings_json: Option<String>,
    },
    Command {
        name: ShellCommandName,
        query: Option<String>,
    },
    /// `selected_id`/`value`: `None` omits the field, `Some(None)` sends JSON `null`, `Some(Some(s))` sends `s`.
    Reply {
        request_id: String,
        ok: bool,
        selected_id: Option<Option<String>>,
        value: Option<Option<String>>,
        error: Option<String>,
    },
    ToastEvent {
        id: String,
        event: ToastEventKind,
    },
    PaletteOpen {
        request: CommandPaletteRequest,
    },
}

pub fn decode_native_command_value(val: &Value) -> Result<NativeCommand, ShBrError> {
    let obj = val.as_object().ok_or_else(|| ShBrError::Malformed {
        message: "not a JSON object".to_string(),
    })?;
    let v: i64 = req_field(obj, "v")?;
    if v != NATIVE_PROTOCOL_VERSION {
        return Err(ShBrError::Malformed {
            message: "unsupported protocol version".to_string(),
        });
    }
    let cmd_type: String = req_field(obj, "type")?;
    match cmd_type.as_str() {
        "navigate" => Ok(NativeCommand::Navigate {
            path: req_field(obj, "path")?,
        }),
        "nav.activate" => Ok(NativeCommand::NavActivate {
            navigator_id: req_field(obj, "navigatorId")?,
            item_id: req_field(obj, "itemId")?,
            new_tab: opt_field(obj, "newTab")?.unwrap_or(false),
        }),
        "nav.action" => Ok(NativeCommand::NavAction {
            navigator_id: req_field(obj, "navigatorId")?,
            action_id: req_field(obj, "actionId")?,
            item_id: opt_field(obj, "itemId")?,
            menu_item_id: opt_field(obj, "menuItemId")?,
        }),
        "nav.picker" => Ok(NativeCommand::NavPicker {
            navigator_id: req_field(obj, "navigatorId")?,
            picker_id: req_field(obj, "pickerId")?,
            value: req_field(obj, "value")?,
        }),
        "nav.filter" => Ok(NativeCommand::NavFilter {
            navigator_id: req_field(obj, "navigatorId")?,
            filter_id: req_field(obj, "filterId")?,
            value: req_field(obj, "value")?,
            checked: req_field(obj, "checked")?,
        }),
        "nav.search" => Ok(NativeCommand::NavSearch {
            navigator_id: req_field(obj, "navigatorId")?,
            search_id: req_field(obj, "searchId")?,
            value: req_field(obj, "value")?,
        }),
        "nav.toggle" => Ok(NativeCommand::NavToggle {
            navigator_id: req_field(obj, "navigatorId")?,
            item_id: req_field(obj, "itemId")?,
            expanded: req_field(obj, "expanded")?,
        }),
        "toolbar.action" => Ok(NativeCommand::ToolbarAction {
            item_id: req_field(obj, "itemId")?,
            menu_item_id: opt_field(obj, "menuItemId")?,
        }),
        "title.action" => Ok(NativeCommand::TitleAction {
            menu_item_id: req_field(obj, "menuItemId")?,
        }),
        "rail.action" => Ok(NativeCommand::RailAction {
            item_id: req_field(obj, "itemId")?,
            menu_item_id: opt_field(obj, "menuItemId")?,
        }),
        "inspector.visibility" => Ok(NativeCommand::InspectorVisibility {
            open: req_field(obj, "open")?,
        }),
        "inspector.selectTab" => Ok(NativeCommand::InspectorSelectTab {
            tab_id: req_field(obj, "tabId")?,
        }),
        "inspector.action" => Ok(NativeCommand::InspectorAction {
            tab_id: req_field(obj, "tabId")?,
            action_id: req_field(obj, "actionId")?,
            item_id: opt_field(obj, "itemId")?,
            menu_item_id: opt_field(obj, "menuItemId")?,
        }),
        "inspector.change" => Ok(NativeCommand::InspectorChange {
            tab_id: req_field(obj, "tabId")?,
            field_id: req_field(obj, "fieldId")?,
            value: req_field(obj, "value")?,
        }),
        "inspector.toggle" => Ok(NativeCommand::InspectorToggle {
            tab_id: req_field(obj, "tabId")?,
            field_id: req_field(obj, "fieldId")?,
            checked: req_field(obj, "checked")?,
        }),
        "companion.context" => Ok(NativeCommand::CompanionContext(req_field(obj, "context")?)),
        "panel.context" => Ok(NativeCommand::PanelContext(req_field(obj, "context")?)),
        "panel.event" => Ok(NativeCommand::PanelEvent {
            tab_id: req_field(obj, "tabId")?,
            event: req_field(obj, "event")?,
            payload_json: opt_field(obj, "payloadJson")?,
        }),
        "appearance" => Ok(NativeCommand::Appearance {
            accent: req_field(obj, "accent")?,
            mode: req_field(obj, "mode")?,
            theme_pref: opt_field(obj, "themePref")?,
            settings_json: opt_field(obj, "settingsJson")?,
        }),
        "command" => Ok(NativeCommand::Command {
            name: req_field(obj, "name")?,
            query: opt_field(obj, "query")?,
        }),
        "reply" => {
            let selected_id = if obj.contains_key("selectedId") {
                Some(opt_field(obj, "selectedId")?)
            } else {
                None
            };
            let value = if obj.contains_key("value") {
                Some(opt_field(obj, "value")?)
            } else {
                None
            };
            Ok(NativeCommand::Reply {
                request_id: req_field(obj, "requestId")?,
                ok: req_field(obj, "ok")?,
                selected_id,
                value,
                error: opt_field(obj, "error")?,
            })
        }
        "toast.event" => Ok(NativeCommand::ToastEvent {
            id: req_field(obj, "id")?,
            event: req_field(obj, "event")?,
        }),
        "palette.open" => Ok(NativeCommand::PaletteOpen {
            request: req_field(obj, "request")?,
        }),
        other => Err(ShBrError::Malformed {
            message: format!("unknown command type {other}"),
        }),
    }
}

fn to_val<T: Serialize>(v: &T) -> Result<Value, ShBrError> {
    serde_json::to_value(v).map_err(|e| ShBrError::Malformed {
        message: format!("encode error: {e}"),
    })
}

pub fn encode_native_command_value(cmd: &NativeCommand) -> Result<Value, ShBrError> {
    let mut m = Map::new();
    m.insert("v".into(), Value::Number(NATIVE_PROTOCOL_VERSION.into()));
    match cmd {
        NativeCommand::Navigate { path } => {
            m.insert("type".into(), Value::String("navigate".into()));
            m.insert("path".into(), Value::String(path.clone()));
        }
        NativeCommand::NavActivate {
            navigator_id,
            item_id,
            new_tab,
        } => {
            m.insert("type".into(), Value::String("nav.activate".into()));
            m.insert("navigatorId".into(), Value::String(navigator_id.clone()));
            m.insert("itemId".into(), Value::String(item_id.clone()));
            if *new_tab {
                m.insert("newTab".into(), Value::Bool(true));
            }
        }
        NativeCommand::NavAction {
            navigator_id,
            action_id,
            item_id,
            menu_item_id,
        } => {
            m.insert("type".into(), Value::String("nav.action".into()));
            m.insert("navigatorId".into(), Value::String(navigator_id.clone()));
            m.insert("actionId".into(), Value::String(action_id.clone()));
            if let Some(v) = item_id {
                m.insert("itemId".into(), Value::String(v.clone()));
            }
            if let Some(v) = menu_item_id {
                m.insert("menuItemId".into(), Value::String(v.clone()));
            }
        }
        NativeCommand::NavPicker {
            navigator_id,
            picker_id,
            value,
        } => {
            m.insert("type".into(), Value::String("nav.picker".into()));
            m.insert("navigatorId".into(), Value::String(navigator_id.clone()));
            m.insert("pickerId".into(), Value::String(picker_id.clone()));
            m.insert("value".into(), Value::String(value.clone()));
        }
        NativeCommand::NavFilter {
            navigator_id,
            filter_id,
            value,
            checked,
        } => {
            m.insert("type".into(), Value::String("nav.filter".into()));
            m.insert("navigatorId".into(), Value::String(navigator_id.clone()));
            m.insert("filterId".into(), Value::String(filter_id.clone()));
            m.insert("value".into(), Value::String(value.clone()));
            m.insert("checked".into(), Value::Bool(*checked));
        }
        NativeCommand::NavSearch {
            navigator_id,
            search_id,
            value,
        } => {
            m.insert("type".into(), Value::String("nav.search".into()));
            m.insert("navigatorId".into(), Value::String(navigator_id.clone()));
            m.insert("searchId".into(), Value::String(search_id.clone()));
            m.insert("value".into(), Value::String(value.clone()));
        }
        NativeCommand::NavToggle {
            navigator_id,
            item_id,
            expanded,
        } => {
            m.insert("type".into(), Value::String("nav.toggle".into()));
            m.insert("navigatorId".into(), Value::String(navigator_id.clone()));
            m.insert("itemId".into(), Value::String(item_id.clone()));
            m.insert("expanded".into(), Value::Bool(*expanded));
        }
        NativeCommand::ToolbarAction {
            item_id,
            menu_item_id,
        } => {
            m.insert("type".into(), Value::String("toolbar.action".into()));
            m.insert("itemId".into(), Value::String(item_id.clone()));
            if let Some(v) = menu_item_id {
                m.insert("menuItemId".into(), Value::String(v.clone()));
            }
        }
        NativeCommand::TitleAction { menu_item_id } => {
            m.insert("type".into(), Value::String("title.action".into()));
            m.insert("menuItemId".into(), Value::String(menu_item_id.clone()));
        }
        NativeCommand::RailAction {
            item_id,
            menu_item_id,
        } => {
            m.insert("type".into(), Value::String("rail.action".into()));
            m.insert("itemId".into(), Value::String(item_id.clone()));
            if let Some(v) = menu_item_id {
                m.insert("menuItemId".into(), Value::String(v.clone()));
            }
        }
        NativeCommand::InspectorVisibility { open } => {
            m.insert("type".into(), Value::String("inspector.visibility".into()));
            m.insert("open".into(), Value::Bool(*open));
        }
        NativeCommand::InspectorSelectTab { tab_id } => {
            m.insert("type".into(), Value::String("inspector.selectTab".into()));
            m.insert("tabId".into(), Value::String(tab_id.clone()));
        }
        NativeCommand::InspectorAction {
            tab_id,
            action_id,
            item_id,
            menu_item_id,
        } => {
            m.insert("type".into(), Value::String("inspector.action".into()));
            m.insert("tabId".into(), Value::String(tab_id.clone()));
            m.insert("actionId".into(), Value::String(action_id.clone()));
            if let Some(v) = item_id {
                m.insert("itemId".into(), Value::String(v.clone()));
            }
            if let Some(v) = menu_item_id {
                m.insert("menuItemId".into(), Value::String(v.clone()));
            }
        }
        NativeCommand::InspectorChange {
            tab_id,
            field_id,
            value,
        } => {
            m.insert("type".into(), Value::String("inspector.change".into()));
            m.insert("tabId".into(), Value::String(tab_id.clone()));
            m.insert("fieldId".into(), Value::String(field_id.clone()));
            m.insert("value".into(), Value::String(value.clone()));
        }
        NativeCommand::InspectorToggle {
            tab_id,
            field_id,
            checked,
        } => {
            m.insert("type".into(), Value::String("inspector.toggle".into()));
            m.insert("tabId".into(), Value::String(tab_id.clone()));
            m.insert("fieldId".into(), Value::String(field_id.clone()));
            m.insert("checked".into(), Value::Bool(*checked));
        }
        NativeCommand::CompanionContext(ctx) => {
            m.insert("type".into(), Value::String("companion.context".into()));
            m.insert("context".into(), to_val(ctx)?);
        }
        NativeCommand::PanelContext(ctx) => {
            m.insert("type".into(), Value::String("panel.context".into()));
            m.insert("context".into(), to_val(ctx)?);
        }
        NativeCommand::PanelEvent {
            tab_id,
            event,
            payload_json,
        } => {
            m.insert("type".into(), Value::String("panel.event".into()));
            m.insert("tabId".into(), Value::String(tab_id.clone()));
            m.insert("event".into(), Value::String(event.clone()));
            if let Some(v) = payload_json {
                m.insert("payloadJson".into(), Value::String(v.clone()));
            }
        }
        NativeCommand::Appearance {
            accent,
            mode,
            theme_pref,
            settings_json,
        } => {
            m.insert("type".into(), Value::String("appearance".into()));
            m.insert("accent".into(), Value::String(accent.clone()));
            m.insert("mode".into(), to_val(mode)?);
            if let Some(v) = theme_pref {
                m.insert("themePref".into(), to_val(v)?);
            }
            if let Some(v) = settings_json {
                m.insert("settingsJson".into(), Value::String(v.clone()));
            }
        }
        NativeCommand::Command { name, query } => {
            m.insert("type".into(), Value::String("command".into()));
            m.insert("name".into(), to_val(name)?);
            if let Some(v) = query {
                m.insert("query".into(), Value::String(v.clone()));
            }
        }
        NativeCommand::Reply {
            request_id,
            ok,
            selected_id,
            value,
            error,
        } => {
            m.insert("type".into(), Value::String("reply".into()));
            m.insert("requestId".into(), Value::String(request_id.clone()));
            m.insert("ok".into(), Value::Bool(*ok));
            if let Some(sel) = selected_id {
                m.insert(
                    "selectedId".into(),
                    match sel {
                        Some(s) => Value::String(s.clone()),
                        None => Value::Null,
                    },
                );
            }
            if let Some(val) = value {
                m.insert(
                    "value".into(),
                    match val {
                        Some(s) => Value::String(s.clone()),
                        None => Value::Null,
                    },
                );
            }
            if let Some(err) = error {
                m.insert("error".into(), Value::String(err.clone()));
            }
        }
        NativeCommand::ToastEvent { id, event } => {
            m.insert("type".into(), Value::String("toast.event".into()));
            m.insert("id".into(), Value::String(id.clone()));
            m.insert("event".into(), to_val(event)?);
        }
        NativeCommand::PaletteOpen { request } => {
            m.insert("type".into(), Value::String("palette.open".into()));
            m.insert("request".into(), to_val(request)?);
        }
    }
    Ok(Value::Object(m))
}

impl Serialize for NativeCommand {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let val = encode_native_command_value(self).map_err(serde::ser::Error::custom)?;
        val.serialize(serializer)
    }
}

/// Protocol version supported by the native bridge.
#[uniffi::export]
pub fn sh_br_protocol_version() -> i64 {
    NATIVE_PROTOCOL_VERSION
}

/// Validates a `PageMessage` JSON payload against protocol v1 rules and returns the validated JSON.
#[uniffi::export]
pub fn sh_br_protocol_validate_page_message(json: String) -> Result<String, ShBrError> {
    let _parsed = decode_page_message(&json)?;
    Ok(json)
}

/// Validates a custom app slug for `openCustomAppWindow` (uses AppsHome reserved slug rules).
#[uniffi::export]
pub fn sh_br_protocol_is_valid_custom_app_slug(slug: String) -> bool {
    validate_slug_with_reserved(&slug, APPS_HOME_RESERVED_SLUGS).is_none()
}

/// Parses and re-encodes a `NativeCommand` JSON payload into canonical wire JSON (unescaped slashes).
#[uniffi::export]
pub fn sh_br_protocol_encode_command(json: String) -> Result<String, ShBrError> {
    let val: Value = serde_json::from_str(&json).map_err(|e| ShBrError::Malformed {
        message: format!("invalid command JSON: {e}"),
    })?;
    let cmd = decode_native_command_value(&val)?;
    let out = encode_native_command_value(&cmd)?;
    serde_json::to_string(&out).map_err(|e| ShBrError::Malformed {
        message: format!("failed to encode command JSON: {e}"),
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn fixture_path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../protocol/native-bridge")
            .join(name)
    }

    fn load_fixture_array(name: &str) -> Vec<Value> {
        let raw = std::fs::read_to_string(fixture_path(name))
            .unwrap_or_else(|e| panic!("failed to read fixture {name}: {e}"));
        serde_json::from_str(&raw).expect("fixture must be a JSON array")
    }

    #[test]
    fn every_page_message_fixture_decodes_and_matches_details() {
        let all = load_fixture_array("page-messages.json");
        assert!(all.len() >= 12);
        let decoded: Vec<PageMessage> = all
            .iter()
            .map(|entry| {
                decode_page_message_value(entry)
                    .unwrap_or_else(|e| panic!("failed to decode fixture {entry}: {e}"))
            })
            .collect();

        assert_eq!(
            decoded[0],
            PageMessage::Ready {
                path: "/spaces".into()
            }
        );
        assert_eq!(
            decoded[1],
            PageMessage::Route {
                path: "/spaces/sp-1".into(),
                area: Some(AreaId::Spaces)
            }
        );
        assert_eq!(
            decoded[2],
            PageMessage::Route {
                path: "/settings".into(),
                area: None
            }
        );

        let hidden: Vec<bool> = decoded
            .iter()
            .filter_map(|m| match m {
                PageMessage::SidebarHidden(h) => Some(*h),
                _ => None,
            })
            .collect();
        assert_eq!(hidden, vec![true, false]);

        assert!(decoded.contains(&PageMessage::Inspector(None)));
        assert!(decoded.contains(&PageMessage::OpenInMain {
            path: "/tickets/VES-412".into(),
            new_tab: true
        }));
        assert!(decoded.contains(&PageMessage::OpenCustomAppWindow {
            slug: "budget".into()
        }));
        assert!(decoded.contains(&PageMessage::ShowShortcuts));
        assert!(decoded.contains(&PageMessage::CommandPaletteClose));
        assert!(decoded.contains(&PageMessage::ToastDismiss {
            id: "toast-1".into()
        }));

        let inspectors: Vec<&InspectorModel> = decoded
            .iter()
            .filter_map(|m| match m {
                PageMessage::Inspector(Some(model)) => Some(model),
                _ => None,
            })
            .collect();
        assert_eq!(inspectors.len(), 2);
        assert_eq!(inspectors[0].id, "ticket:VES-412");
        assert_eq!(
            inspectors[0].tabs[0].sections.as_ref().unwrap()[0]
                .items
                .len(),
            12
        );
        assert_eq!(
            inspectors[0].tabs[0].sections.as_ref().unwrap()[0].items[5]
                .steps
                .as_ref()
                .unwrap()
                .last()
                .unwrap()
                .state,
            InspectorStepState::NeedsHuman
        );
        assert_eq!(inspectors[1].id, "chat:c1");
        assert_eq!(inspectors[1].tabs[0].kind, InspectorTabKind::Panel);
        assert_eq!(inspectors[1].tabs[0].width, Some(InspectorWidth::Wide));
    }

    #[test]
    fn every_native_command_fixture_round_trips_identically() {
        let all = load_fixture_array("native-commands.json");
        assert!(all.len() >= 10);
        for entry in all {
            let cmd = decode_native_command_value(&entry)
                .unwrap_or_else(|e| panic!("failed to decode command fixture {entry}: {e}"));
            let out = encode_native_command_value(&cmd).expect("encode must succeed");
            assert_eq!(out, entry, "round-trip mismatch for {entry}");

            let json = serde_json::to_string(&entry).unwrap();
            let reencoded = sh_br_protocol_encode_command(json).unwrap();
            let parsed_back: Value = serde_json::from_str(&reencoded).unwrap();
            assert_eq!(parsed_back, entry);
        }
    }

    #[test]
    fn rejects_invalid_messages_and_handles_tristate_reply() {
        assert!(sh_br_protocol_validate_page_message(r#"{"v":1,"type":"nope"}"#.into()).is_err());
        assert!(
            sh_br_protocol_validate_page_message(r#"{"v":2,"type":"ready","path":"/"}"#.into())
                .is_err()
        );
        assert!(
            sh_br_protocol_validate_page_message(r#"{"v":1,"type":"sidebarHidden"}"#.into())
                .is_err()
        );
        assert!(
            sh_br_protocol_validate_page_message(
                r#"{"v":1,"type":"openCustomAppWindow","slug":"docs"}"#.into()
            )
            .is_err()
        );
        assert!(
            sh_br_protocol_validate_page_message(
                r#"{"v":1,"type":"openCustomAppWindow","slug":"bad slug"}"#.into()
            )
            .is_err()
        );

        let with_null = sh_br_protocol_encode_command(
            r#"{"v":1,"type":"reply","requestId":"a","ok":true,"selectedId":null}"#.into(),
        )
        .unwrap();
        assert!(with_null.contains(r#""selectedId":null"#));

        let without_sel = sh_br_protocol_encode_command(
            r#"{"v":1,"type":"reply","requestId":"a","ok":true}"#.into(),
        )
        .unwrap();
        assert!(!without_sel.contains("selectedId"));
    }
}
