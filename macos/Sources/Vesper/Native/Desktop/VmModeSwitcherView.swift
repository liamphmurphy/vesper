import SwiftUI
import VesperCore

/// Interaction surface shared by Unified Desktop/Workspace VMs (`/desktops/:id`)
/// and Step Into Run (`/dev/chat/:chatId`).
enum VmViewMode: String, Equatable, CaseIterable {
    case desktop
    case terminal

    var label: String {
        switch self {
        case .desktop: return "Desktop"
        case .terminal: return "Terminal"
        }
    }
}

/// Compact `Desktop | Terminal` segmented toggle shared between `DesktopScreen`
/// and `DevScreen` (Step Into Run).
struct VmModeSwitcherPill: View {
    @Environment(\.vesperTheme) private var theme
    let mode: VmViewMode
    let desktopEnabled: Bool
    let desktopHelp: String
    let onSelect: (VmViewMode) -> Void

    var body: some View {
        let p = theme.palette
        HStack(spacing: 2) {
            pillButton(.desktop, enabled: desktopEnabled, helpText: desktopHelp)
            pillButton(.terminal, enabled: true, helpText: "Interactive SwiftTerm vsock PTY (tmux / bash)")
        }
        .padding(2)
        .background(p.background, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border, lineWidth: 1))
    }

    private func pillButton(_ target: VmViewMode, enabled: Bool, helpText: String) -> some View {
        let p = theme.palette
        let active = mode == target
        return Button(target.label) {
            onSelect(target)
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .font(.system(size: 11, weight: active ? .semibold : .regular))
        .foregroundStyle(active ? p.text : (enabled ? p.secondaryText : p.tertiaryText))
        .padding(.horizontal, 10)
        .padding(.vertical, 4)
        .background(active ? p.selected : Color.clear, in: RoundedRectangle(cornerRadius: 5))
        .help(helpText)
    }
}

/// Shared viewport switching cleanly between `DesktopCanvasView` (`MTKView` over
/// `PORT_DISPLAY`) and `DevTerminalRepresentable` (`SwiftTerm` over vsock PTY).
struct VmModeStageView: View {
    let mode: VmViewMode
    let desktopId: String
    let desktopConnection: DesktopConnection
    let terminalModel: DevTerminalModel
    let terminalReconnectSeq: Int
    let interactive: Bool
    var autoTakeOverOnInput: Bool = false
    let client: APIClient?
    let onTakeOver: () -> Void
    let onToggleFullscreen: () -> Void

    var body: some View {
        switch mode {
        case .desktop:
            DesktopCanvasView(
                connection: desktopConnection,
                interactive: interactive,
                autoTakeOverOnInput: autoTakeOverOnInput,
                onTakeOver: onTakeOver
            )
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        case .terminal:
            DevTerminalRepresentable(
                model: terminalModel,
                desktopId: desktopId,
                client: client,
                onFullscreenShortcut: onToggleFullscreen
            )
            .id("desktop-pty-\(desktopId)-\(terminalReconnectSeq)")
            .padding(4)
            .background(Color(red: 0.11, green: 0.13, blue: 0.13))
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }
}
