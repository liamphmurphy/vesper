import SwiftUI
import VesperCore

/// Shown over the page while the stack is starting or failed, or when a page failed to load.
struct OfflineView: View {
    let app: AppModel
    let state: ShellState
    let kind: WindowKind
    let retry: () -> Void
    let restartStack: () -> Void
    let showLogs: () -> Void

    private var theme: ThemeTokens {
        state.theme ?? app.effectiveTheme()
    }

    var body: some View {
        let p = theme.palette
        ZStack {
            Rectangle().fill(p.background)
            content(p: p).padding(32).frame(maxWidth: 460)
        }
        .foregroundStyle(p.text)
        .environment(\.vesperTheme, theme)
    }

    @ViewBuilder private func content(p: NativePalette) -> some View {
        if kind == .vesper, !app.isUsingRemoteProfile, app.connection == nil, let health = app.stack?.health {
            stackStatus(health, p: p)
        } else if let error = state.loadError {
            VStack(spacing: 14) {
                Image(systemName: "wifi.exclamationmark").font(.system(size: 34)).foregroundStyle(p.secondaryText)
                Text("Couldn't load this page").vesperText(.title, theme).foregroundStyle(p.text)
                Text(error).vesperText(.body, theme).foregroundStyle(p.secondaryText).multilineTextAlignment(.center)
                HStack {
                    Button("Retry", action: retry).keyboardShortcut(.defaultAction)
                    if kind == .vesper, !app.isUsingRemoteProfile, app.stack != nil {
                        Button("Restart Stack", action: restartStack)
                        Button("Show Logs…", action: showLogs)
                    }
                }
            }
        } else {
            ProgressView().controlSize(.large)
        }
    }

    @ViewBuilder private func stackStatus(_ health: StackHealth, p: NativePalette) -> some View {
        VStack(spacing: 14) {
            switch health.phase {
            case .error, .stopped, .degraded:
                let tint = health.phase == .degraded
                    ? theme.swiftUIColor("pill-human-fg", fallback: .orange)
                    : theme.swiftUIColor("pill-blocked-fg", fallback: .red)
                Image(systemName: health.phase == .degraded ? "exclamationmark.triangle" : "xmark.octagon")
                    .font(.system(size: 34)).foregroundStyle(tint)
            default:
                ProgressView().controlSize(.large)
            }
            Text(health.title).vesperText(.title, theme).foregroundStyle(p.text)
            if !health.message.isEmpty { Text(health.message).vesperText(.body, theme).foregroundStyle(p.secondaryText).multilineTextAlignment(.center) }
            if let next = health.nextStep { Text(next).vesperText(.body, theme).foregroundStyle(p.text).multilineTextAlignment(.center) }
            if let fraction = health.downloadFraction {
                ProgressView(value: fraction).frame(maxWidth: 260)
            }
            if health.phase == .error || health.phase == .stopped || health.phase == .degraded {
                HStack {
                    Button("Restart Stack", action: restartStack).keyboardShortcut(.defaultAction)
                    Button("Show Logs…", action: showLogs)
                }
            }
        }
    }
}
