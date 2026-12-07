import Foundation
import VesperClient

// MARK: - Wire DTOs

fileprivate struct TermSocketUrlReq: Encodable {
    let scheme: String?
    let host: String?
    let port: Int
    let cols: Int
    let rows: Int
}

fileprivate struct TermOriginReq: Encodable {
    let scheme: String?
    let host: String?
    let port: Int?
}

fileprivate struct TermResizeReq: Encodable {
    let cols: Int
    let rows: Int
}

fileprivate struct TermStringReq: Encodable {
    let value: String
}

fileprivate struct TermOptStringReq: Encodable {
    let value: String?
}

fileprivate struct TermStringResp: Decodable {
    let value: String
}

fileprivate struct TermOptStringResp: Decodable {
    let value: String?
}

fileprivate struct TermBoolResp: Decodable {
    let value: Bool
}

fileprivate struct TermStatusLabelReq: Encodable {
    let enabled: Bool
    let state: String
    let step: String?
}

fileprivate struct TermPillReq: Encodable {
    let connection: String
    let enabled: Bool
    let state: String
    let step: String?
}

fileprivate struct TermPillResp: Decodable {
    let label: String
    let tone: String
}

fileprivate struct TermIsBusyReq: Encodable {
    let state: String
    let action: String?
}

fileprivate struct TermFullscreenShortcutReq: Encodable {
    let key: String
    let command: Bool
    let control: Bool
    let option: Bool
    let shift: Bool
}

fileprivate struct TermShortcutItemWire: Decodable {
    let keys: String
    let description: String
}

fileprivate struct TermShortcutGroupWire: Decodable {
    let title: String
    let items: [TermShortcutItemWire]
}

fileprivate struct TermShortcutGroupsResp: Decodable {
    let groups: [TermShortcutGroupWire]
}

fileprivate struct TermSnapshotLinesReq: Encodable {
    let text: String
    let maxLines: Int
}

fileprivate struct TermLinesResp: Decodable {
    let lines: [String]
}

fileprivate struct TermSnapshotFilenameReq: Encodable {
    let epochSecs: Int64
}

fileprivate struct TermSnapshotMarkdownReq: Encodable {
    let lines: [String]
    let selection: String?
    let cols: Int
    let rows: Int
    let epochMs: Int64
}

fileprivate struct TermSecureInputReq: Encodable {
    let enabled: Bool
    let terminalFocused: Bool
    let windowIsKey: Bool
}

fileprivate struct TermChatSessionLabelReq: Encodable {
    let state: String
    let available: Bool
    let step: String?
}

fileprivate struct TermChatSessionPillReq: Encodable {
    let connection: String
    let state: String
    let available: Bool
    let step: String?
}

fileprivate struct TermChatSessionBusyReq: Encodable {
    let state: String
    let hasAction: Bool
}

fileprivate struct TermEditedFileWire: Encodable {
    let additions: Int
    let deletions: Int
}

fileprivate struct TermEditedFilesReq: Encodable {
    let files: [TermEditedFileWire]
}

fileprivate struct TermEditedTotalsResp: Decodable {
    let files: Int
    let additions: Int
    let deletions: Int
}

fileprivate struct TermNavActionReq: Encodable {
    let navigatorId: String
    let itemId: String
}

/// The Dev workspace terminal's rules: the Swift port of the terminal half of web/lib/dev-workspace.ts
/// (the web's xterm.js terminal is gone; Settings still uses the rest of that file).
public enum DevTerminalLogic {
    /// The terminal socket's state, shown in the header pill and the full-screen overlay's dot.
    public enum Connection: Sendable, Equatable {
        case connecting, connected, disconnected

        fileprivate var wireValue: String {
            switch self {
            case .connecting: "connecting"
            case .connected: "connected"
            case .disconnected: "disconnected"
            }
        }
    }

    // MARK: Socket

    /// The terminal socket for the workspace's port, on the host the app reaches Vesper at:
    /// `ws(s)://host:port/ws?cols=…&rows=…`. The runner serves it on a playground port beside the API.
    public static func socketURL(base: URL, port: Int, cols: Int, rows: Int) -> URL? {
        let req = TermSocketUrlReq(
            scheme: base.scheme,
            host: base.host(percentEncoded: false),
            port: port,
            cols: cols,
            rows: rows
        )
        let json = enToolsCall(op: "terminal.socket_url", inputJson: RustBridge.encode(req))
        guard let urlStr = RustBridge.decode(TermOptStringResp.self, from: json)?.value else { return nil }
        return URL(string: urlStr)
    }

    /// The `Origin` the socket must send: the runner only lets Vesper's own pages attach (it compares
    /// against WEB_URL/PUBLIC_URL as `scheme://host[:port]`), and the Mac app talks to that origin.
    public static func origin(of base: URL) -> String? {
        let req = TermOriginReq(
            scheme: base.scheme,
            host: base.host(percentEncoded: false),
            port: base.port
        )
        let json = enToolsCall(op: "terminal.origin", inputJson: RustBridge.encode(req))
        return RustBridge.decode(TermOptStringResp.self, from: json)?.value
    }

    /// The control message that resizes the PTY (server/internal/runner/dev_workspace.go). Sent as a text
    /// frame; keystrokes go as binary frames so any byte reaches the shell.
    public static func resizeMessage(cols: Int, rows: Int) -> String {
        let json = enToolsCall(
            op: "terminal.resize_message",
            inputJson: RustBridge.encode(TermResizeReq(cols: cols, rows: rows))
        )
        return RustBridge.decode(TermStringResp.self, from: json)?.value
            ?? "{\"type\":\"resize\",\"cols\":\(max(1, cols)),\"rows\":\(max(1, rows))}"
    }

    // MARK: Status

    public static func statusTone(_ state: API.DevWorkspace.State) -> String {
        let json = enToolsCall(
            op: "terminal.status_tone",
            inputJson: RustBridge.encode(TermStringReq(value: state.rawValue))
        )
        return RustBridge.decode(TermStringResp.self, from: json)?.value ?? "neutral"
    }

    public static func statusLabel(enabled: Bool, state: API.DevWorkspace.State, step: String?) -> String {
        let req = TermStatusLabelReq(enabled: enabled, state: state.rawValue, step: step)
        let json = enToolsCall(op: "terminal.status_label", inputJson: RustBridge.encode(req))
        return RustBridge.decode(TermStringResp.self, from: json)?.value ?? "Stopped"
    }

    /// The header pill: the socket's state once it's open or opening, the workspace's otherwise.
    public static func pill(connection: Connection, enabled: Bool, state: API.DevWorkspace.State, step: String?) -> (label: String, tone: String) {
        let req = TermPillReq(connection: connection.wireValue, enabled: enabled, state: state.rawValue, step: step)
        let json = enToolsCall(op: "terminal.pill", inputJson: RustBridge.encode(req))
        if let resp = RustBridge.decode(TermPillResp.self, from: json) {
            return (resp.label, resp.tone)
        }
        return ("Stopped", "neutral")
    }

    /// While the container starts or an action runs, the workspace is polled every 2 s (the web's BUSY_MS).
    public static func isBusy(state: API.DevWorkspace.State, action: String?) -> Bool {
        let req = TermIsBusyReq(state: state.rawValue, action: action)
        let json = enToolsCall(op: "terminal.is_busy", inputJson: RustBridge.encode(req))
        return RustBridge.decode(TermBoolResp.self, from: json)?.value ?? false
    }

    // MARK: Keys

    public static let fullscreenHint = "⌘⇧↵"

    /// ⌘⇧↵ (or ⌃⇧↵) toggles full screen; the terminal never sees it. `key` is the event's characters
    /// ignoring modifiers ("\r" for Return, "\u{3}" for keypad Enter).
    public static func isFullscreenShortcut(key: String, command: Bool, control: Bool, option: Bool, shift: Bool) -> Bool {
        let req = TermFullscreenShortcutReq(key: key, command: command, control: control, option: option, shift: shift)
        let json = enToolsCall(op: "terminal.is_fullscreen_shortcut", inputJson: RustBridge.encode(req))
        return RustBridge.decode(TermBoolResp.self, from: json)?.value ?? false
    }

    public struct ShortcutGroup: Sendable, Equatable {
        public var title: String
        public var items: [(keys: String, description: String)]

        public static func == (a: ShortcutGroup, b: ShortcutGroup) -> Bool {
            a.title == b.title && a.items.elementsEqual(b.items) { $0.keys == $1.keys && $0.description == $1.description }
        }
    }

    public static func tmuxPrefixLabel(_ prefix: API.DevWorkspace.TmuxPrefix?) -> String {
        let json = enToolsCall(
            op: "terminal.tmux_prefix_label",
            inputJson: RustBridge.encode(TermOptStringReq(value: prefix?.rawValue))
        )
        return RustBridge.decode(TermStringResp.self, from: json)?.value ?? "Ctrl+b"
    }

    /// The Shortcuts sheet. LazyVim and tmux as on the web; the last group is the Mac app's (the web's
    /// described the browser's keyboard lock, which a native view doesn't need).
    public static func shortcutGroups(tmuxPrefix: API.DevWorkspace.TmuxPrefix?) -> [ShortcutGroup] {
        let json = enToolsCall(
            op: "terminal.shortcut_groups",
            inputJson: RustBridge.encode(TermOptStringReq(value: tmuxPrefix?.rawValue))
        )
        guard let resp = RustBridge.decode(TermShortcutGroupsResp.self, from: json) else { return [] }
        return resp.groups.map { g in
            ShortcutGroup(title: g.title, items: g.items.map { ($0.keys, $0.description) })
        }
    }

    // MARK: Clipboard

    /// Largest OSC 52 payload the terminal copies, in base64 characters (web OSC52_MAX_PAYLOAD).
    public static let osc52MaxPayload = 1 << 20

    /// The text of an OSC 52 clipboard write (tmux and Neovim copy through it), already base64-decoded by
    /// the emulator. Nil for an empty or oversized payload or one that isn't UTF-8. Reads ("?") are never
    /// answered, so the container can't read the host clipboard.
    public static func osc52Text(_ content: Data) -> String? {
        guard !content.isEmpty, content.count <= osc52MaxPayload / 4 * 3 else { return nil }
        let json = enToolsCall(
            op: "terminal.osc52_text",
            inputJson: RustBridge.encode(TermStringReq(value: content.base64EncodedString()))
        )
        return RustBridge.decode(TermOptStringResp.self, from: json)?.value
    }

    // MARK: Send to chat

    /// The last `maxLines` lines of the buffer's text up to its last non-blank line, each trimmed on the
    /// right (web extractTerminalLines).
    public static func snapshotLines(_ text: String, maxLines: Int = 120) -> [String] {
        let json = enToolsCall(
            op: "terminal.snapshot_lines",
            inputJson: RustBridge.encode(TermSnapshotLinesReq(text: text, maxLines: maxLines))
        )
        return RustBridge.decode(TermLinesResp.self, from: json)?.lines ?? []
    }

    /// "dev-terminal-20261116-061530.md" (UTC).
    public static func snapshotFilename(at date: Date) -> String {
        let secs = Int64(floor(date.timeIntervalSince1970))
        let json = enToolsCall(
            op: "terminal.snapshot_filename",
            inputJson: RustBridge.encode(TermSnapshotFilenameReq(epochSecs: secs))
        )
        return RustBridge.decode(TermStringResp.self, from: json)?.value ?? "dev-terminal.md"
    }

    /// The Markdown file "Send to chat" attaches: the selection (if any) and the visible output.
    public static func snapshotMarkdown(lines: [String], selection: String?, cols: Int, rows: Int, at date: Date) -> String {
        let epochMs = Int64((date.timeIntervalSince1970 * 1000.0).rounded())
        let req = TermSnapshotMarkdownReq(lines: lines, selection: selection, cols: cols, rows: rows, epochMs: epochMs)
        let json = enToolsCall(op: "terminal.snapshot_markdown", inputJson: RustBridge.encode(req))
        return RustBridge.decode(TermStringResp.self, from: json)?.value ?? ""
    }

    /// A code fence longer than any backtick run inside.
    static func fence(_ s: String) -> String {
        let json = enToolsCall(
            op: "terminal.fence",
            inputJson: RustBridge.encode(TermStringReq(value: s))
        )
        return RustBridge.decode(TermStringResp.self, from: json)?.value ?? "```\n\(s)\n```"
    }

    // MARK: Secure Keyboard Entry

    /// Whether secure event input should be on: the person turned it on and a Dev terminal has the
    /// keyboard in the key window (Terminal.app's Secure Keyboard Entry).
    public static func wantsSecureInput(enabled: Bool, terminalFocused: Bool, windowIsKey: Bool) -> Bool {
        let req = TermSecureInputReq(enabled: enabled, terminalFocused: terminalFocused, windowIsKey: windowIsKey)
        let json = enToolsCall(op: "terminal.wants_secure_input", inputJson: RustBridge.encode(req))
        return RustBridge.decode(TermBoolResp.self, from: json)?.value ?? false
    }

    // MARK: - Step Into Run (chat-attached microVM PTY)

    public static func chatSessionTone(_ state: API.ChatDevSession.State) -> String {
        let json = enToolsCall(
            op: "terminal.chat_session_tone",
            inputJson: RustBridge.encode(TermStringReq(value: state.rawValue))
        )
        return RustBridge.decode(TermStringResp.self, from: json)?.value ?? "neutral"
    }

    public static func chatSessionLabel(_ session: API.ChatDevSession) -> String {
        let req = TermChatSessionLabelReq(
            state: session.state.rawValue,
            available: session.available,
            step: session.step?.value
        )
        let json = enToolsCall(op: "terminal.chat_session_label", inputJson: RustBridge.encode(req))
        return RustBridge.decode(TermStringResp.self, from: json)?.value ?? "No active repository"
    }

    public static func chatSessionPill(connection: Connection, session: API.ChatDevSession) -> (label: String, tone: String) {
        let req = TermChatSessionPillReq(
            connection: connection.wireValue,
            state: session.state.rawValue,
            available: session.available,
            step: session.step?.value
        )
        let json = enToolsCall(op: "terminal.chat_session_pill", inputJson: RustBridge.encode(req))
        if let resp = RustBridge.decode(TermPillResp.self, from: json) {
            return (resp.label, resp.tone)
        }
        return ("No active repository", "neutral")
    }

    public static func isChatSessionBusy(_ session: API.ChatDevSession) -> Bool {
        let req = TermChatSessionBusyReq(
            state: session.state.rawValue,
            hasAction: session.action?.value != nil
        )
        let json = enToolsCall(op: "terminal.is_chat_session_busy", inputJson: RustBridge.encode(req))
        return RustBridge.decode(TermBoolResp.self, from: json)?.value ?? false
    }

    public static func isChatSessionActive(_ session: API.ChatDevSession) -> Bool {
        let json = enToolsCall(
            op: "terminal.is_chat_session_active",
            inputJson: RustBridge.encode(TermStringReq(value: session.state.rawValue))
        )
        return RustBridge.decode(TermBoolResp.self, from: json)?.value ?? false
    }

    public static func shortSha(_ sha: String) -> String {
        let json = enToolsCall(
            op: "terminal.short_sha",
            inputJson: RustBridge.encode(TermStringReq(value: sha))
        )
        return RustBridge.decode(TermStringResp.self, from: json)?.value ?? ""
    }

    public static func editedTotals(_ files: [API.ChatDevSessionEditedFile]) -> (files: Int, additions: Int, deletions: Int) {
        let req = TermEditedFilesReq(files: files.map { TermEditedFileWire(additions: $0.additions, deletions: $0.deletions) })
        let json = enToolsCall(op: "terminal.edited_totals", inputJson: RustBridge.encode(req))
        if let resp = RustBridge.decode(TermEditedTotalsResp.self, from: json) {
            return (resp.files, resp.additions, resp.deletions)
        }
        return (0, 0, 0)
    }

    public static func editedSummary(_ files: [API.ChatDevSessionEditedFile]) -> String {
        let req = TermEditedFilesReq(files: files.map { TermEditedFileWire(additions: $0.additions, deletions: $0.deletions) })
        let json = enToolsCall(op: "terminal.edited_summary", inputJson: RustBridge.encode(req))
        return RustBridge.decode(TermStringResp.self, from: json)?.value ?? "Clean working tree"
    }

    // MARK: - Sidebar NavModel

    public static let navId = "dev-workspace"
    public static let sendToChatItem = "action:send-to-chat"
    public static let handBackItem = "action:hand-back"
    public static let revertEditsItem = "action:revert-edits"
    public static let detachItem = "action:detach"
    public static let openChatItem = "action:open-chat"
    public static let reconnectItem = "action:reconnect"
    public static let startItem = "action:start"
    public static let fullscreenItem = "action:fullscreen"
    public static let shortcutsItem = "action:shortcuts"
    public static let settingsItem = "action:settings"

    public static func navModel(
        workspace: API.DevWorkspace?,
        connection: Connection,
        actionPending: Bool = false
    ) -> NavModel {
        var sections: [NavSection] = []

        if let ws = workspace {
            let status = pill(connection: connection, enabled: ws.enabled, state: ws.state, step: ws.step?.value)
            let tone: Tone = Tone(rawValue: status.tone) ?? .neutral
            sections.append(NavSection(id: "status", items: [
                NavItem(
                    id: "workspace-status",
                    title: status.label,
                    subtitle: ws.enabled ? "/workspace \u{00B7} \(tmuxPrefixLabel(ws.tmuxPrefix))" : "Disabled in Settings",
                    status: tone,
                    disabled: true
                ),
            ]))

            var actionItems: [NavItem] = []
            let port = ws.state == .ready ? ws.port?.value : nil
            if ws.enabled {
                if port != nil {
                    actionItems.append(NavItem(id: sendToChatItem, title: "Send to chat", icon: "msg"))
                    if connection == .disconnected {
                        actionItems.append(NavItem(id: reconnectItem, title: "Reconnect terminal", icon: "refresh"))
                    }
                    actionItems.append(NavItem(id: fullscreenItem, title: "Fullscreen", icon: "expand", trailing: fullscreenHint))
                } else if ws.state != .starting {
                    actionItems.append(NavItem(id: startItem, title: "Start container", icon: "play", disabled: actionPending))
                }
                actionItems.append(NavItem(id: shortcutsItem, title: "Keyboard shortcuts", icon: "bolt"))
            }
            actionItems.append(NavItem(id: settingsItem, title: "Workspace settings", icon: "gear", href: "/settings#dev-workspace"))
            sections.append(NavSection(id: "actions", title: "Scratch workspace", items: actionItems))

            if ws.enabled && !ws.repos.isEmpty {
                sections.append(NavSection(
                    id: "repos",
                    title: "Repositories",
                    items: ws.repos.map { repo in
                        NavItem(
                            id: "repo:\(repo.directory)",
                            title: repo.directory,
                            subtitle: repo.repoUrl,
                            icon: "branch",
                            disabled: true
                        )
                    },
                    badge: NavBadge(text: "\(ws.repos.count)")
                ))
            }
        } else {
            sections.append(NavSection(id: "loading", items: [], emptyText: "Loading workspace\u{2026}"))
        }

        return NavModel(
            id: navId,
            title: "Dev workspace",
            sections: sections
        )
    }

    public static func chatNavModel(
        session: API.ChatDevSession?,
        chatTitle: String? = nil,
        connection: Connection,
        actionPending: Bool = false
    ) -> NavModel {
        var sections: [NavSection] = []

        if let session {
            let status = chatSessionPill(connection: connection, session: session)
            let tone: Tone = Tone(rawValue: status.tone) ?? .neutral
            let branchLabel = session.branch.isEmpty ? "/workspace" : session.branch
            let sha = shortSha(session.baseSha)
            let subtitle = sha.isEmpty ? branchLabel : "\(branchLabel) \u{00B7} \(sha)"
            sections.append(NavSection(id: "status", items: [
                NavItem(
                    id: "chat-dev-status",
                    title: status.label,
                    subtitle: subtitle,
                    status: tone,
                    disabled: true
                ),
            ]))

            var actionItems: [NavItem] = []
            let port = session.state == .attached ? session.port?.value : nil
            let busy = isChatSessionBusy(session) || actionPending
            if port != nil {
                actionItems.append(NavItem(id: handBackItem, title: "Hand back & resume", icon: "play", disabled: busy))
                if !session.editedFiles.isEmpty {
                    actionItems.append(NavItem(id: revertEditsItem, title: "Revert my edits", icon: "refresh", disabled: busy))
                }
                actionItems.append(NavItem(id: sendToChatItem, title: "Send selection to chat", icon: "msg"))
                if connection == .disconnected {
                    actionItems.append(NavItem(id: reconnectItem, title: "Reconnect PTY", icon: "refresh"))
                }
                actionItems.append(NavItem(id: detachItem, title: "Detach from run", icon: "xmark", disabled: busy))
                actionItems.append(NavItem(id: fullscreenItem, title: "Fullscreen", icon: "expand", trailing: fullscreenHint))
            } else if session.available && !busy {
                actionItems.append(NavItem(id: startItem, title: "Attach to run", icon: "play"))
            }
            actionItems.append(NavItem(id: openChatItem, title: "Back to chat", icon: "msg"))
            actionItems.append(NavItem(id: shortcutsItem, title: "Keyboard shortcuts", icon: "bolt"))
            sections.append(NavSection(id: "actions", title: "Step Into Run", items: actionItems))

            if !session.editedFiles.isEmpty {
                sections.append(NavSection(
                    id: "edits",
                    title: "Your edits",
                    items: session.editedFiles.map { file in
                        NavItem(
                            id: "edit:\(file.path)",
                            title: (file.path as NSString).lastPathComponent,
                            subtitle: file.path,
                            icon: "doc",
                            trailing: "+\(file.additions) −\(file.deletions)",
                            disabled: true
                        )
                    },
                    badge: NavBadge(text: "\(session.editedFiles.count)")
                ))
            }
        } else {
            sections.append(NavSection(id: "loading", items: [], emptyText: "Attaching to run\u{2026}"))
        }

        let title = chatTitle.flatMap { $0.isEmpty ? nil : $0 } ?? "Step Into Run"
        return NavModel(
            id: navId,
            title: title,
            sections: sections
        )
    }

    public enum NavActionResult: String, Sendable, Equatable {
        case sendToChat
        case handBack
        case revertEdits
        case detach
        case openChat
        case reconnect
        case start
        case fullscreen
        case shortcuts
        case settings
    }

    public static func navAction(for command: NativeCommand) -> NavActionResult? {
        guard case .navActivate(let navigatorId, let itemId, _) = command else { return nil }
        let json = enToolsCall(
            op: "terminal.nav_action",
            inputJson: RustBridge.encode(TermNavActionReq(navigatorId: navigatorId, itemId: itemId))
        )
        guard let raw = RustBridge.decode(TermOptStringResp.self, from: json)?.value else { return nil }
        return NavActionResult(rawValue: raw)
    }
}

/// Keeps `EnableSecureEventInput`/`DisableSecureEventInput` balanced: the system counts calls, so each
/// terminal enables at most once and disables only what it enabled.
public struct SecureInputBalance: Sendable, Equatable {
    public enum Change: Sendable, Equatable { case enable, disable }
    public private(set) var isOn = false

    public init() {}

    /// The call to make so secure input matches `wanted`, or nil when it already does.
    public mutating func update(wanted: Bool) -> Change? {
        guard wanted != isOn else { return nil }
        isOn = wanted
        return wanted ? .enable : .disable
    }
}

/// The web terminal's Gruvbox palette and font (xterm.js `GRUVBOX_THEME`, 13 pt ui-monospace).
public enum DevTerminalTheme {
    public static let fontSize = 13.0
    public static let background = "#282828"
    public static let foreground = "#ebdbb2"
    public static let cursor = "#ebdbb2"
    public static let selection = "#504945"
    /// The frame around the terminal (`bg-[#1d2021]`), the overlay's border and its muted text.
    public static let chrome = "#1d2021"
    public static let chromeBorder = "#3c3836"
    public static let mutedText = "#a89984"
    /// The overlay's status dot: connected, connecting, disconnected.
    public static let dotConnected = "#b8bb26"
    public static let dotConnecting = "#fabd2f"
    public static let dotDisconnected = "#fb4934"
    /// ANSI 0–15: black, red, green, yellow, blue, magenta, cyan, white, then the bright ones.
    public static let ansi = [
        "#282828", "#cc241d", "#98971a", "#d79921", "#458588", "#b16286", "#689d6a", "#a89984",
        "#928374", "#fb4934", "#b8bb26", "#fabd2f", "#83a598", "#d3869b", "#8ec07c", "#ebdbb2",
    ]
}
