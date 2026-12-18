//! Per-frame hit-test registry and scroll zones for mouse interaction in `vesper-tui`.

use ratatui::layout::Rect;

use crate::app::DrawerTab;
use crate::picker::PickerKind;

/// Interactive target mapped to a rendered screen rectangle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClickTarget {
    // Sidebar controls
    NewChat,
    SpaceFilter(Option<String>),
    SelectChat(String),
    ToggleSidebar,
    SidebarApprovalCard,
    OpenPalette,
    OpenShortcuts,

    // Context header pills
    OpenPersonaPicker,
    OpenHarnessPicker,
    OpenRepoPicker,
    ToggleDrawer,

    // Right Plan / Trace drawer
    DrawerTab(DrawerTab),

    // Transcript interactions
    FocusTranscript,
    ToggleActivity,
    CopyMessage(usize),
    RetryLastTurn,

    // Inline approval controls in transcript
    InlineApprovePush(String),
    InlineDeclinePush(String),
    InlineInspectPush(String),
    InlinePickChoice(String),
    InlineOpenAsk,
    InlineStartWorkflow { workflow_id: String, input: String },

    // Composer controls
    FocusComposer { rel_row: u16, rel_col: u16 },
    ComposerMention,
    ComposerSlashCommands,
    ComposerExternalEditor,
    ComposerToggleInputStyle,
    ComposerMode(crate::app::SendMode),
    ComposerStop,
    ComposerSend,

    // Picker / Command Palette overlay
    PickerTab(PickerKind),
    PickerItem(usize),

    // Approval modal overlay
    ApprovalApprovePush(String),
    ApprovalDeclinePush(String),
    ApprovalSelectChoice(usize),
    ApprovalStartWorkflow,
    ApprovalSubmitAsk,
    ApprovalSelectAskField(usize),
    ApprovalClose,

    // Backdrop dismiss and interior click sink for modals/overlays
    ModalBackdrop,
    ModalBody,
}

/// Scrollable pane zones so mouse wheel events always scroll the pane under the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollZone {
    Sidebar,
    Transcript,
    Drawer,
    Picker,
}

#[derive(Debug, Clone)]
struct HitRegion {
    rect: Rect,
    target: ClickTarget,
}

#[derive(Debug, Clone)]
struct ZoneRegion {
    rect: Rect,
    zone: ScrollZone,
}

/// Deterministic hit-test map rebuilt on each `ui::draw` pass.
///
/// Regions are checked in reverse registration order so later-drawn overlays and
/// inline buttons naturally take precedence over their containing panes.
#[derive(Debug, Default, Clone)]
pub struct HitMap {
    regions: Vec<HitRegion>,
    scroll_zones: Vec<ZoneRegion>,
}

impl HitMap {
    pub fn clear(&mut self) {
        self.regions.clear();
        self.scroll_zones.clear();
    }

    pub fn push(&mut self, rect: Rect, target: ClickTarget) {
        if rect.width == 0 || rect.height == 0 {
            return;
        }
        self.regions.push(HitRegion { rect, target });
    }

    pub fn push_scroll_zone(&mut self, rect: Rect, zone: ScrollZone) {
        if rect.width == 0 || rect.height == 0 {
            return;
        }
        self.scroll_zones.push(ZoneRegion { rect, zone });
    }

    pub fn hit_test(&self, col: u16, row: u16) -> Option<ClickTarget> {
        self.regions
            .iter()
            .rev()
            .find(|r| contains(r.rect, col, row))
            .map(|r| match &r.target {
                ClickTarget::FocusComposer { .. } => ClickTarget::FocusComposer {
                    rel_row: row.saturating_sub(r.rect.y),
                    rel_col: col.saturating_sub(r.rect.x),
                },
                other => other.clone(),
            })
    }

    pub fn scroll_zone(&self, col: u16, row: u16) -> Option<ScrollZone> {
        self.scroll_zones
            .iter()
            .rev()
            .find(|z| contains(z.rect, col, row))
            .map(|z| z.zone)
    }

    /// Returns the first registered screen rectangle for `target` (useful in tests).
    pub fn rect_for(&self, target: &ClickTarget) -> Option<Rect> {
        self.regions
            .iter()
            .rev()
            .find(|r| &r.target == target)
            .map(|r| r.rect)
    }
}

pub fn contains(rect: Rect, col: u16, row: u16) -> bool {
    col >= rect.x
        && col < rect.x.saturating_add(rect.width)
        && row >= rect.y
        && row < rect.y.saturating_add(rect.height)
}
