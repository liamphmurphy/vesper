import SwiftUI
import VesperCore

struct ChatComposerPresentation {
    let inline: Bool
    let docked: Bool
    let hasLivePlan: Bool

    var standalone: Bool { !inline && !docked }
    var maxWidth: CGFloat { inline ? .infinity : (docked ? 860 : 768) }
    var cornerRadius: CGFloat { standalone ? 17 : 15 }
    var minHeight: CGFloat? { standalone ? 113 : nil }
    var showsLiveBars: Bool { !standalone && hasLivePlan }

    // Only the action group preserves source order and right alignment across wrapped rows.
    var contextControlGroup: ChatComposerControlsLayoutLogic.ControlGroup {
        standalone ? .trailingAction : .leadingPicker
    }

    func showsStop(isRunning: Bool, hasContent: Bool) -> Bool {
        isRunning && !hasContent && !standalone
    }
}

struct ChatRunningSendControls: View {
    @Environment(\.vesperTheme) private var theme
    @Binding var selection: ChatSendMode
    let resolvedMode: ChatSendMode
    let supportsSteer: Bool
    let hasCommand: Bool
    let canSubmit: Bool
    let isSending: Bool
    let submit: () -> Void

    var showsSteer: Bool {
        supportsSteer && resolvedMode != .steer && !hasCommand
    }

    func steerOnce() {
        guard showsSteer, canSubmit else { return }
        // submit resolves the mode synchronously. Keep the user's Return action.
        let preferred = selection
        selection = .steer
        defer { selection = preferred }
        submit()
    }

    var body: some View {
        let colors = ChatSendButtonStyle.colors(for: resolvedMode, theme: theme)
        HStack(spacing: 6) {
            if showsSteer {
                Button(action: steerOnce) {
                    Text("Steer")
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                        .padding(.horizontal, 14)
                        .frame(height: 36)
                        .background(theme.swiftUIColor("state-done", fallback: .green).opacity(0.12), in: RoundedRectangle(cornerRadius: 11))
                }
                .buttonStyle(.plain)
                .disabled(!canSubmit)
                .help(ChatSendMode.steer.hint)
            }

            HStack(spacing: 0) {
                Button(action: submit) {
                    Text(isSending ? "Sending…" : ccChatCapabilityActionLabel(mode: resolvedMode, supportsSteer: supportsSteer))
                        .padding(.leading, 10)
                        .padding(.trailing, 6)
                        .frame(height: 36)
                        .contentShape(Rectangle())
                }
                .disabled(!canSubmit)
                .opacity(canSubmit ? 1 : 0.55)
                .help(ccChatCapabilityModeHint(mode: resolvedMode, supportsSteer: supportsSteer))
                .keyboardShortcut(.return, modifiers: [.command])

                Rectangle().opacity(0.35).frame(width: 1, height: 14)
                Menu {
                    Picker("Send as", selection: $selection) {
                        ForEach(ChatSendMode.runningModes) { mode in
                            Text(ccChatCapabilityModeLabel(mode: mode, supportsSteer: supportsSteer))
                                .tag(mode)
                        }
                    }
                    .pickerStyle(.inline)
                } label: {
                    Image(systemName: "chevron.down")
                        .font(.system(size: 10, weight: .semibold))
                        .frame(width: 25, height: 36)
                        .contentShape(Rectangle())
                }
                .menuStyle(.button)
                .menuIndicator(.hidden)
                .accessibilityLabel("Send as")
                .disabled(isSending)
            }
            .buttonStyle(.plain)
            .font(.system(size: theme.pointSize(.small), weight: .semibold))
            .foregroundStyle(colors.fg)
            .background(colors.bg, in: RoundedRectangle(cornerRadius: 11))
        }
    }
}
