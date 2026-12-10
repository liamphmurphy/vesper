import AppKit
import SwiftUI
import VesperCore

/// The terminal session behind /dev: the emulator view, its PTY socket, and the full-screen state.
@MainActor
@Observable
final class DevTerminalModel {
    var connection: DevTerminalLogic.Connection = .disconnected
    var fullscreen = false
    var shortcutsOpen = false
    /// "Sent to chat" shows on the button for a moment after a snapshot goes out.
    var sentNotice = false
    var actionPending = false

    @ObservationIgnored private(set) weak var view: DevTerminalNSView?
    @ObservationIgnored let socket = DevTerminalConnection()
    /// Whether entering full screen put the window into macOS full screen (so leaving takes it out).
    @ObservationIgnored var enteredWindowFullScreen = false

    init() {
        socket.onStateChange = { [weak self] state in self?.socketChanged(state) }
        socket.onOutput = { [weak self] bytes in self?.view?.output(bytes) }
    }

    /// A fresh emulator for this port (the web made a new xterm.js per connection too): attach and dial.
    func attach(_ view: DevTerminalNSView, port: Int, client: APIClient?) {
        self.view = view
        guard let client else { return }
        let size = view.size
        socket.connect(base: client.baseURL, port: port, cols: size.cols, rows: size.rows, client: client)
    }

    /// Attaches to a unified Desktop/Workspace VM's authenticated PTY WebSocket
    /// (`/api/v1/desktops/{id}/pty`).
    func attach(_ view: DevTerminalNSView, desktopId: String, client: APIClient?) {
        self.view = view
        guard let client else { return }
        let size = view.size
        let cols = UInt16(max(20, min(size.cols, 600)))
        let rows = UInt16(max(8, min(size.rows, 200)))
        guard let urlStr = dtPtyWsUrl(
            baseUrl: client.baseURL.absoluteString,
            desktopId: desktopId,
            cols: cols,
            rows: rows
        ), let url = URL(string: urlStr) else {
            return
        }
        socket.connect(url: url, origin: DevTerminalLogic.origin(of: client.baseURL), client: client)
    }

    func detach(_ view: DevTerminalNSView) {
        guard self.view === view else { return }
        socket.close()
        self.view = nil
    }

    func focus() {
        guard let view else { return }
        view.window?.makeFirstResponder(view)
    }

    private func socketChanged(_ state: DevTerminalLogic.Connection) {
        connection = state
        // As the web's onopen: the PTY starts at the URL's size, so send the laid-out size and focus.
        if state == .connected, let size = view?.size {
            socket.resize(cols: size.cols, rows: size.rows)
            focus()
        }
    }
}

/// /dev and /dev/chat/:chatId: native SwiftTerm terminal on either a chat run's live microVM PTY
/// (Step Into Run) or the standalone scratch Nix + LazyVim container.
struct DevScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @State private var model = DevTerminalModel()
    @State private var reconnectSeq = 0
    @State private var autoStarted = false
    @State private var secureKeyboardEnabled = DevSecureKeyboardEntry.isEnabled
    /// Step Into Run defaults strictly to Terminal mode (never forcing labwc or
    /// spinning up a new VM); if the chat has an attached desktop VM, users can
    /// toggle into its live Metal canvas inline.
    @State private var stepMode: VmViewMode = .terminal
    @State private var linkedChatDesktop: DesktopVmDTO?
    @State private var chatDesktopConnection = DesktopConnection()

    private static let workspaceRequest = API.getDevWorkspace()
    private static let recentChatsRequest = API.listChats()

    private var chatId: String? {
        context.match.params["chatId"]
    }

    private var chatDevRequest: APIRequest<API.ChatDevSession>? {
        chatId.map { API.getChatDevSession(id: $0) }
    }

    private var chatMetaRequest: APIRequest<API.ChatSession>? {
        chatId.map { API.getChat(id: $0) }
    }

    var body: some View {
        if let chatId, let devReq = chatDevRequest {
            stepIntoRunBody(chatId: chatId, devReq: devReq)
        } else {
            standaloneBody
        }
    }

    // MARK: - Step Into Run (/dev/chat/:chatId)

    @ViewBuilder
    private func stepIntoRunBody(chatId: String, devReq: APIRequest<API.ChatDevSession>) -> some View {
        let entry = context.store.entry(devReq)
        let chatMeta = chatMetaRequest.flatMap { context.store.entry($0).data }
        let currentChrome = buildChatChrome(session: entry.data, chatTitle: chatMeta?.title)

        Group {
            if let session = entry.data {
                chatWorkspace(chatId: chatId, session: session, chatTitle: chatMeta?.title)
            } else if let error = entry.error {
                QueryErrorView(message: "Couldn\u{2019}t load run terminal: \(error.userMessage)") {
                    Task { _ = await context.store.refetch(devReq) }
                }
            } else {
                GeometryReader { proxy in SkeletonBar(height: proxy.size.height) }.padding(16)
            }
        }
        .task(id: chatId) {
            autoStarted = false
            stepMode = .terminal
            chatDesktopConnection.close()
            linkedChatDesktop = nil
            context.store.load(devReq)
            if let chatMetaRequest { context.store.load(chatMetaRequest) }
            if let client = context.store.client,
               let list = try? await client.get("/api/v1/desktops", as: DesktopListDTO.self) {
                linkedChatDesktop = list.desktops.first(where: { $0.chatId == chatId && $0.state == "running" })
            }
        }
        .task(id: "\(chatId)|\(entry.data?.available ?? false)|\(entry.data?.state.rawValue ?? "")|\(entry.data?.action?.value?.rawValue ?? "")") {
            // Auto-attach when opening /dev/chat/:chatId for a chat whose session is currently stopped.
            guard !autoStarted, !model.actionPending,
                  let session = entry.data,
                  session.available,
                  session.state == .stopped,
                  session.action?.value == nil else { return }
            autoStarted = true
            attachToChatRun(chatId: chatId)
        }
        .task(id: "\(chatId)|\(entry.data.map { DevTerminalLogic.isChatSessionBusy($0) } ?? false)|\(entry.data?.state == .attached)") {
            guard let session = entry.data else { return }
            if DevTerminalLogic.isChatSessionBusy(session) {
                while !Task.isCancelled {
                    try? await Task.sleep(for: .seconds(1.5))
                    if Task.isCancelled { return }
                    _ = await context.store.refetch(devReq)
                }
            } else if session.state == .attached {
                // Keep dirty-file stats fresh while the person edits inside Neovim/tmux.
                while !Task.isCancelled {
                    try? await Task.sleep(for: .seconds(5))
                    if Task.isCancelled { return }
                    _ = await context.store.refetch(devReq)
                }
            }
        }
        .onChange(of: currentChrome, initial: true) { _, next in
            context.chrome = next
        }
        .onAppear {
            context.store.observe(devReq)
            if let chatMetaRequest { context.store.observe(chatMetaRequest) }
            context.chrome = currentChrome
            context.onCommand = { command in
                handleCommand(command)
            }
        }
        .onDisappear {
            chatDesktopConnection.close()
            context.onCommand = nil
            context.store.stopObserving(devReq.key)
            if let chatMetaRequest { context.store.stopObserving(chatMetaRequest.key) }
            setFullscreen(false)
        }
        .onReceive(NotificationCenter.default.publisher(for: DevSecureKeyboardEntry.didChange)) { _ in
            secureKeyboardEnabled = DevSecureKeyboardEntry.isEnabled
        }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didExitFullScreenNotification)) { note in
            guard model.fullscreen, model.enteredWindowFullScreen, (note.object as? NSWindow) === context.window()?.window else { return }
            model.enteredWindowFullScreen = false
            setFullscreen(false)
        }
        .sheet(isPresented: $model.shortcutsOpen, onDismiss: { model.focus() }) {
            DevShortcutsSheet(groups: DevTerminalLogic.shortcutGroups(tmuxPrefix: nil))
        }
    }

    private func chatWorkspace(chatId: String, session: API.ChatDevSession, chatTitle: String?) -> some View {
        let port = session.state == .attached ? session.port?.value : nil
        return VStack(spacing: 0) {
            if !model.fullscreen {
                chatHeader(chatId: chatId, session: session, chatTitle: chatTitle, port: port)
            }
            if session.state == .error, let error = session.error?.value, !error.isEmpty {
                Text(error)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    .padding(.horizontal, 16)
                    .padding(.vertical, 8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.1)))
                    .overlay(alignment: .bottom) { Rectangle().fill(theme.palette.border).frame(height: 1) }
            }
            if stepMode == .desktop, (linkedChatDesktop != nil || port != nil) {
                VStack(spacing: 0) {
                    if let err = chatDesktopConnection.lastError, !err.isEmpty {
                        HStack(spacing: 8) {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .foregroundStyle(.orange)
                            Text(err)
                                .vesperText(.small, theme)
                                .lineLimit(2)
                            Spacer()
                            Button("Back to Terminal") {
                                stepMode = .terminal
                                chatDesktopConnection.close()
                            }
                            .buttonStyle(.vesper())
                        }
                        .padding(.horizontal, 12)
                        .padding(.vertical, 6)
                        .background(Color.orange.opacity(0.12))
                    }
                    DesktopCanvasView(
                        connection: chatDesktopConnection,
                        interactive: (linkedChatDesktop?.controlMode ?? "you") != "watch",
                        onTakeOver: nil
                    )
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            } else if let port {
                DevTerminalRepresentable(model: model, port: port, client: context.store.client) { toggleFullscreen() }
                    .id("chat-\(chatId)-\(port)-\(reconnectSeq)")
                    .padding(4)
            } else {
                chatNotReady(chatId: chatId, session: session)
            }
        }
        .background(gruvbox(DevTerminalTheme.chrome))
        .clipShape(RoundedRectangle(cornerRadius: model.fullscreen ? 0 : 8))
        .overlay {
            if !model.fullscreen { RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border) }
        }
        .overlay(alignment: .topTrailing) {
            if model.fullscreen { fullscreenOverlay(port: port) }
        }
        .padding(model.fullscreen ? 0 : 12)
    }

    private func chatHeader(chatId: String, session: API.ChatDevSession, chatTitle: String?, port: Int?) -> some View {
        let pill = DevTerminalLogic.chatSessionPill(connection: model.connection, session: session)
        let busy = DevTerminalLogic.isChatSessionBusy(session) || model.actionPending
        let branchLabel = session.branch.isEmpty ? "/workspace" : session.branch
        let sha = DevTerminalLogic.shortSha(session.baseSha)

        return HStack(spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: "terminal")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(theme.palette.accent)
                Text(chatTitle.flatMap { $0.isEmpty ? nil : $0 } ?? "Step Into Run")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .lineLimit(1)
                Text(sha.isEmpty ? branchLabel : "\(branchLabel) · \(sha)")
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .foregroundStyle(theme.palette.tertiaryText)
                    .lineLimit(1)
                TonePill(label: pill.label, tone: pill.tone)
                if !session.editedFiles.isEmpty {
                    Text(DevTerminalLogic.editedSummary(session.editedFiles))
                        .font(.system(size: theme.pointSize(.micro), weight: .medium, design: .monospaced))
                        .foregroundStyle(theme.palette.accent)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 2)
                        .background(theme.palette.accent.opacity(0.14), in: Capsule())
                        .lineLimit(1)
                }
            }
            Spacer(minLength: 8)
            HStack(spacing: 6) {
                VmModeSwitcherPill(
                    mode: stepMode,
                    desktopEnabled: linkedChatDesktop != nil || port != nil,
                    desktopHelp: linkedChatDesktop != nil
                        ? "Attach lazily to this chat's live Wayland desktop"
                        : port != nil
                            ? "Attach lazily to this run microVM's live Wayland display (/display) without starting a new VM"
                            : "Attach to the run terminal first before opening live desktop"
                ) { next in
                    stepMode = next
                    if next == .desktop, let client = context.store.client {
                        if let linked = linkedChatDesktop {
                            chatDesktopConnection.connect(
                                base: client.baseURL,
                                desktopId: linked.id,
                                width: linked.width,
                                height: linked.height,
                                scaleX100: linked.scaleX100,
                                client: client
                            )
                        } else if let port,
                                  let termUrl = DevTerminalLogic.socketURL(base: client.baseURL, port: port, cols: 120, rows: 36),
                                  let dispStr = dtStepIntoRunDisplayWsUrl(terminalUrl: termUrl.absoluteString),
                                  let dispUrl = URL(string: dispStr) {
                            chatDesktopConnection.connect(
                                url: dispUrl,
                                origin: DevTerminalLogic.origin(of: client.baseURL),
                                width: 1280,
                                height: 800,
                                scaleX100: 200,
                                client: client
                            )
                        }
                    } else {
                        chatDesktopConnection.close()
                    }
                }
                Button(model.sentNotice ? "Sent" : "Send to chat", action: sendToChat)
                    .disabled(port == nil)
                    .help("Attach the visible terminal output (and any selected text) to a chat")
                if port != nil && model.connection == .disconnected {
                    Button("Reconnect") { reconnectSeq += 1 }
                }
                if !session.editedFiles.isEmpty {
                    Button("Revert") { handBackChatRun(chatId: chatId, revert: true) }
                        .disabled(busy)
                        .help("Discard uncommitted edits made since checkpoint \(sha)")
                }
                if port != nil {
                    Button("Detach") { detachChatRun(chatId: chatId) }
                        .disabled(busy)
                        .help("Close the PTY without resuming the persona")
                    Button("Hand back") { handBackChatRun(chatId: chatId, revert: false) }
                        .buttonStyle(.vesper(.primary))
                        .disabled(busy)
                        .help("Snapshot your edits, detach the PTY, and resume the persona")
                } else if session.available && !busy {
                    Button("Attach") { attachToChatRun(chatId: chatId) }
                        .buttonStyle(.vesper(.primary))
                }
                Button("Shortcuts") { model.shortcutsOpen = true }
                Button(action: toggleFullscreen) {
                    Image(systemName: "arrow.up.left.and.arrow.down.right")
                }
                .disabled(port == nil)
                .help("Toggle fullscreen (\(DevTerminalLogic.fullscreenHint))")
            }
            .buttonStyle(.vesper())
        }
        .vesperText(.body, theme)
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(theme.palette.surface)
        .overlay(alignment: .bottom) { Rectangle().fill(theme.palette.border).frame(height: 1) }
    }

    private func chatNotReady(chatId: String, session: API.ChatDevSession) -> some View {
        let busy = DevTerminalLogic.isChatSessionBusy(session) || model.actionPending
        return VStack(spacing: 12) {
            Text(DevTerminalLogic.chatSessionLabel(session))
                .font(.system(size: 15, weight: .medium))
                .foregroundStyle(gruvbox(DevTerminalTheme.foreground))
            Text(session.available
                 ? "Attaching LazyVim + tmux directly into this chat run\u{2019}s microVM checkout with git checkpoint tracking."
                 : "Attach a repository to this chat or run a coding turn first before stepping into its microVM.")
                .font(.system(size: 13))
                .foregroundStyle(gruvbox(DevTerminalTheme.mutedText))
            HStack(spacing: 8) {
                if session.available && !busy {
                    Button("Attach to run") { attachToChatRun(chatId: chatId) }
                        .buttonStyle(.vesper(.primary))
                }
                Button("Back to chat") { closeOrReturnToChat(chatId: chatId) }
                    .buttonStyle(.vesper())
            }
        }
        .multilineTextAlignment(.center)
        .frame(maxWidth: 440)
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    // MARK: - Standalone Scratch Workspace (/dev)

    private var standaloneBody: some View {
        let entry = context.store.entry(Self.workspaceRequest)
        let recentChats = context.store.entry(Self.recentChatsRequest).data?.chats ?? []
        let codingChats = recentChats.filter { !($0.repoUrl ?? "").isEmpty || $0.currentRunId != nil }.prefix(4)
        let currentChrome = buildChrome(workspace: entry.data)

        return Group {
            if let ws = entry.data {
                if ws.enabled {
                    workspace(ws, codingChats: Array(codingChats))
                } else {
                    disabled(codingChats: Array(codingChats))
                }
            } else if let error = entry.error {
                QueryErrorView(message: "Couldn\u{2019}t load dev workspace: \(error.userMessage)") {
                    Task { _ = await context.store.refetch(Self.workspaceRequest) }
                }
            } else {
                GeometryReader { proxy in SkeletonBar(height: proxy.size.height) }.padding(16)
            }
        }
        .task {
            context.store.load(Self.workspaceRequest)
            context.store.load(Self.recentChatsRequest)
        }
        .task(id: entry.data.map { "\($0.enabled)|\($0.state.rawValue)|\($0.action?.value?.rawValue ?? "")" } ?? "") {
            // Start an enabled, stopped dev workspace on demand when the user opens /dev rather
            // than booting its VM unconditionally at app launch.
            guard !autoStarted, !model.actionPending,
                  let ws = entry.data, ws.enabled, ws.state == .stopped, ws.action?.value == nil else { return }
            autoStarted = true
            run(.start)
        }
        .task(id: entry.data.map { DevTerminalLogic.isBusy(state: $0.state, action: $0.action?.value?.rawValue) } ?? false) {
            // While the container starts or an action runs, poll as the web did (every 2 s).
            guard let ws = entry.data, DevTerminalLogic.isBusy(state: ws.state, action: ws.action?.value?.rawValue) else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(2))
                if Task.isCancelled { return }
                _ = await context.store.refetch(Self.workspaceRequest)
            }
        }
        .onChange(of: currentChrome, initial: true) { _, next in
            context.chrome = next
        }
        .onAppear {
            context.store.observe(Self.workspaceRequest)
            context.store.observe(Self.recentChatsRequest)
            context.chrome = currentChrome
            context.onCommand = { command in
                handleCommand(command)
            }
        }
        .onDisappear {
            context.onCommand = nil
            context.store.stopObserving(Self.workspaceRequest.key)
            context.store.stopObserving(Self.recentChatsRequest.key)
            setFullscreen(false)
        }
        .onReceive(NotificationCenter.default.publisher(for: DevSecureKeyboardEntry.didChange)) { _ in
            secureKeyboardEnabled = DevSecureKeyboardEntry.isEnabled
        }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didExitFullScreenNotification)) { note in
            // Leaving macOS full screen another way (the green button, ⌃⌘F) leaves the terminal's too.
            guard model.fullscreen, model.enteredWindowFullScreen, (note.object as? NSWindow) === context.window()?.window else { return }
            model.enteredWindowFullScreen = false
            setFullscreen(false)
        }
        .sheet(isPresented: $model.shortcutsOpen, onDismiss: { model.focus() }) {
            DevShortcutsSheet(groups: DevTerminalLogic.shortcutGroups(tmuxPrefix: entry.data?.tmuxPrefix))
        }
    }

    // MARK: Chrome

    private func buildChrome(workspace: API.DevWorkspace?) -> NativeChrome {
        NativeChrome(
            title: "Dev workspace",
            titleMenu: [MenuItem(id: "dev.secure-keyboard", label: "Secure Keyboard Entry", icon: "lock",
                                 checked: secureKeyboardEnabled)],
            navigator: DevTerminalLogic.navModel(
                workspace: workspace,
                connection: model.connection,
                actionPending: model.actionPending
            )
        )
    }

    private func buildChatChrome(session: API.ChatDevSession?, chatTitle: String?) -> NativeChrome {
        NativeChrome(
            title: chatTitle.flatMap { $0.isEmpty ? nil : $0 } ?? "Step Into Run",
            titleMenu: [MenuItem(id: "dev.secure-keyboard", label: "Secure Keyboard Entry", icon: "lock",
                                 checked: secureKeyboardEnabled)],
            navigator: DevTerminalLogic.chatNavModel(
                session: session,
                chatTitle: chatTitle,
                connection: model.connection,
                actionPending: model.actionPending
            )
        )
    }

    private func handleCommand(_ command: NativeCommand) {
        if case .titleAction(menuItemId: "dev.secure-keyboard") = command {
            DevSecureKeyboardEntry.isEnabled.toggle()
            return
        }
        guard let action = DevTerminalLogic.navAction(for: command) else { return }
        switch action {
        case .sendToChat: sendToChat()
        case .handBack:
            if let chatId { handBackChatRun(chatId: chatId, revert: false) }
        case .revertEdits:
            if let chatId { handBackChatRun(chatId: chatId, revert: true) }
        case .detach:
            if let chatId { detachChatRun(chatId: chatId) }
        case .openChat:
            if let chatId { closeOrReturnToChat(chatId: chatId) }
        case .reconnect: reconnectSeq += 1
        case .start:
            if let chatId {
                attachToChatRun(chatId: chatId)
            } else {
                run(.start)
            }
        case .fullscreen: toggleFullscreen()
        case .shortcuts: model.shortcutsOpen = true
        case .settings: context.navigate("/settings#dev-workspace")
        }
    }

    // MARK: States

    private func disabled(codingChats: [API.ChatSession]) -> some View {
        VStack(spacing: 12) {
            LibraryEmptyState(icon: "terminal", title: "Scratch dev workspace is disabled",
                              message: "Step Into Run attaches directly to any coding chat\u{2019}s microVM. Enable the scratch Nix + LazyVim container in Settings if you also want an ad-hoc terminal.")
            if !codingChats.isEmpty {
                activeCodingChatsStrip(codingChats)
                    .frame(maxWidth: 560)
            }
            Button("Configure in Settings") { context.navigate("/settings#dev-workspace") }
                .buttonStyle(.vesper(.primary))
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func workspace(_ ws: API.DevWorkspace, codingChats: [API.ChatSession]) -> some View {
        let port = ws.state == .ready ? ws.port?.value : nil
        return VStack(spacing: 0) {
            if !model.fullscreen {
                header(ws, port: port)
                unifiedFleetBanner
                if !codingChats.isEmpty {
                    activeCodingChatsStrip(codingChats)
                }
            }
            if ws.state == .error, let error = ws.error?.value, !error.isEmpty {
                Text(error)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    .padding(.horizontal, 16)
                    .padding(.vertical, 8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.1)))
                    .overlay(alignment: .bottom) { Rectangle().fill(theme.palette.border).frame(height: 1) }
            }
            if let port {
                DevTerminalRepresentable(model: model, port: port, client: context.store.client) { toggleFullscreen() }
                    .id("\(port)-\(reconnectSeq)")
                    .padding(4)
            } else {
                notReady(ws)
            }
        }
        .background(gruvbox(DevTerminalTheme.chrome))
        .clipShape(RoundedRectangle(cornerRadius: model.fullscreen ? 0 : 8))
        .overlay {
            if !model.fullscreen { RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border) }
        }
        .overlay(alignment: .topTrailing) {
            if model.fullscreen { fullscreenOverlay(port: port) }
        }
        .padding(model.fullscreen ? 0 : 16)
    }

    private var unifiedFleetBanner: some View {
        let p = theme.palette
        return HStack(spacing: 8) {
            Image(systemName: "server.rack")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(p.accent)
            Text("Standalone workspaces are now unified under Desktops (Terminal + lazy Wayland GUI per VM).")
                .font(.system(size: theme.pointSize(.micro)))
                .foregroundStyle(p.secondaryText)
            Spacer()
            Button("Open Desktops →") {
                context.navigate("/desktops")
            }
            .buttonStyle(.vesper())
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(p.accent.opacity(0.08))
        .overlay(alignment: .bottom) { Rectangle().fill(p.border).frame(height: 1) }
    }

    private func activeCodingChatsStrip(_ chats: [API.ChatSession]) -> some View {
        let p = theme.palette
        return HStack(spacing: 8) {
            Image(systemName: "bolt.horizontal.circle")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(p.accent)
            Text("Step into a coding chat:")
                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                .foregroundStyle(p.secondaryText)
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
                    ForEach(chats, id: \.id) { chat in
                        Button {
                            context.navigate("/dev/chat/\(chat.id)")
                        } label: {
                            HStack(spacing: 4) {
                                Circle()
                                    .fill(chat.state == .running ? p.accent : p.tertiaryText)
                                    .frame(width: 5, height: 5)
                                Text(ChatNav.chatTitle(chat.title))
                                    .lineLimit(1)
                            }
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            .foregroundStyle(p.text)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(p.background, in: Capsule())
                            .overlay(Capsule().stroke(p.border, lineWidth: 1))
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(p.surface)
        .overlay(alignment: .bottom) { Rectangle().fill(p.border).frame(height: 1) }
    }

    private func header(_ ws: API.DevWorkspace, port: Int?) -> some View {
        let pill = DevTerminalLogic.pill(connection: model.connection, enabled: ws.enabled, state: ws.state, step: ws.step?.value)
        return HStack(spacing: 10) {
            HStack(spacing: 10) {
                Text("Scratch workspace").font(.system(size: theme.pointSize(.body), weight: .semibold))
                Text("/workspace")
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .foregroundStyle(theme.palette.tertiaryText)
                TonePill(label: pill.label, tone: pill.tone)
            }
            Spacer(minLength: 8)
            HStack(spacing: 8) {
                Button(model.sentNotice ? "Sent to chat" : "Send to chat", action: sendToChat)
                    .disabled(port == nil)
                    .help("Attach the visible terminal output (and any selected text) to a chat")
                if port != nil && model.connection == .disconnected {
                    Button("Reconnect") { reconnectSeq += 1 }
                }
                Button("Shortcuts") { model.shortcutsOpen = true }
                Button("Settings") { context.navigate("/settings#dev-workspace") }
                Button(action: toggleFullscreen) {
                    HStack(spacing: 6) {
                        Text("Fullscreen")
                        Text(DevTerminalLogic.fullscreenHint).font(.system(size: theme.pointSize(.micro) + 1, design: .monospaced)).opacity(0.7)
                    }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(port == nil)
                .help("Toggle fullscreen (\(DevTerminalLogic.fullscreenHint))")
            }
            .buttonStyle(.vesper())
        }
        .vesperText(.body, theme)
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(theme.palette.surface)
        .overlay(alignment: .bottom) { Rectangle().fill(theme.palette.border).frame(height: 1) }
    }

    private func notReady(_ ws: API.DevWorkspace) -> some View {
        VStack(spacing: 12) {
            Text(ws.state == .starting ? (ws.step?.value.flatMap { $0.isEmpty ? nil : $0 } ?? "Preparing Nix + LazyVim container…")
                                       : "Dev workspace container is not ready yet.")
                .font(.system(size: 15, weight: .medium))
                .foregroundStyle(gruvbox(DevTerminalTheme.foreground))
            Text("First boot builds the Nix profile and clones configured repositories.")
                .font(.system(size: 13))
                .foregroundStyle(gruvbox(DevTerminalTheme.mutedText))
            if ws.state != .starting {
                Button("Start container") { run(.start) }
                    .buttonStyle(.vesper(.primary))
                    .disabled(model.actionPending)
            }
        }
        .multilineTextAlignment(.center)
        .frame(maxWidth: 420)
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    /// Full screen's floating bar: the socket's dot, Reconnect when it dropped, and Exit (web overlay).
    private func fullscreenOverlay(port: Int?) -> some View {
        let dot = switch model.connection {
        case .connected: DevTerminalTheme.dotConnected
        case .connecting: DevTerminalTheme.dotConnecting
        case .disconnected: DevTerminalTheme.dotDisconnected
        }
        return DevFullscreenBar {
            HStack(spacing: 8) {
                Circle().fill(gruvbox(dot)).frame(width: 6, height: 6)
                if port != nil && model.connection == .disconnected {
                    Button("Reconnect") { reconnectSeq += 1 }
                        .buttonStyle(DevOverlayButtonStyle(filled: false))
                }
                Button(action: toggleFullscreen) {
                    HStack(spacing: 4) {
                        Text("Exit").fontWeight(.medium)
                        Text(DevTerminalLogic.fullscreenHint).font(.system(size: 10, design: .monospaced)).opacity(0.7)
                    }
                }
                .buttonStyle(DevOverlayButtonStyle(filled: true))
                .help("Exit fullscreen (\(DevTerminalLogic.fullscreenHint))")
            }
        }
        .padding(.top, 8)
        .padding(.trailing, 12)
    }

    private func gruvbox(_ hex: String) -> Color {
        let c = RGBA(hex: hex) ?? RGBA(red: 0, green: 0, blue: 0)
        return Color(.sRGB, red: c.red, green: c.green, blue: c.blue, opacity: c.alpha)
    }

    // MARK: Actions

    private func run(_ action: API.DevWorkspaceActionRequest.Action) {
        model.actionPending = true
        Task {
            defer { model.actionPending = false }
            do {
                let ws = try await context.store.mutate(API.devWorkspaceAction(body: .init(action: action)))
                context.store.setData(ws, for: Self.workspaceRequest)
            } catch {
                context.showToast(ToastItemModel(id: "dev.action", title: "Couldn\u{2019}t start the container",
                                                 description: (error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error))
            }
        }
    }

    private func attachToChatRun(chatId: String) {
        model.actionPending = true
        Task {
            defer { model.actionPending = false }
            do {
                let session = try await context.store.mutate(
                    API.attachChatDevSession(id: chatId, body: .init()),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
                context.store.setData(session, for: API.getChatDevSession(id: chatId))
            } catch {
                context.showToast(ToastItemModel(
                    id: "dev.chat.attach",
                    title: "Couldn\u{2019}t attach to chat microVM",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                ))
            }
        }
    }

    private func handBackChatRun(chatId: String, revert: Bool, runGates: Bool = false) {
        model.actionPending = true
        Task {
            defer { model.actionPending = false }
            do {
                let session = try await context.store.mutate(
                    API.handBackChatDevSession(
                        id: chatId,
                        body: .init(message: nil, revert: revert, runGates: runGates)
                    ),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
                context.store.setData(session, for: API.getChatDevSession(id: chatId))
                context.showToast(ToastItemModel(
                    id: "dev.chat.handback",
                    title: revert ? "Reverted human edits" : "Handed back to persona",
                    tone: .success
                ))
                if !revert {
                    closeOrReturnToChat(chatId: chatId)
                }
            } catch {
                context.showToast(ToastItemModel(
                    id: "dev.chat.handback",
                    title: revert ? "Couldn\u{2019}t revert edits" : "Couldn\u{2019}t hand back run",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                ))
            }
        }
    }

    private func detachChatRun(chatId: String) {
        model.actionPending = true
        Task {
            defer { model.actionPending = false }
            do {
                let session = try await context.store.mutate(
                    API.detachChatDevSession(id: chatId),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
                context.store.setData(session, for: API.getChatDevSession(id: chatId))
                closeOrReturnToChat(chatId: chatId)
            } catch {
                context.showToast(ToastItemModel(
                    id: "dev.chat.detach",
                    title: "Couldn\u{2019}t detach from run",
                    description: (error as? APIError)?.userMessage ?? error.localizedDescription,
                    tone: .error
                ))
            }
        }
    }

    private func closeOrReturnToChat(chatId: String) {
        if let controller = context.window(), controller.isSplitActive {
            controller.closeFocusedPane()
        } else {
            context.navigate("/chat/\(chatId)")
        }
    }

    private func toggleFullscreen() { setFullscreen(!model.fullscreen) }

    /// The web's fullscreen gave the terminal the whole screen: here the window enters macOS full screen
    /// (unless it already is) and the sidebar folds, then both come back as they were.
    private func setFullscreen(_ on: Bool) {
        guard on != model.fullscreen else { return }
        let controller = context.window()
        model.fullscreen = on
        controller?.state.sidebarHidden = on
        if let window = controller?.window {
            let isFull = window.styleMask.contains(.fullScreen)
            if on && !isFull {
                model.enteredWindowFullScreen = true
                window.toggleFullScreen(nil)
            } else if !on && model.enteredWindowFullScreen {
                model.enteredWindowFullScreen = false
                if isFull { window.toggleFullScreen(nil) }
            }
        }
        DispatchQueue.main.async { model.focus() }
    }

    /// Writes the visible output (and the selection) to a Markdown file and offers it to a chat through
    /// the app's send picker, as Screenshot to Chat does. The web attached it to the open companion chat.
    private func sendToChat() {
        guard let view = model.view, let aux = context.window()?.app.aux else { return }
        let now = Date()
        let size = view.size
        let markdown = DevTerminalLogic.snapshotMarkdown(lines: DevTerminalLogic.snapshotLines(view.bufferText), selection: view.selectedText,
                                                         cols: size.cols, rows: size.rows, at: now)
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("vesper-dev-\(UUID().uuidString.prefix(8))", isDirectory: true)
        let file = dir.appendingPathComponent(DevTerminalLogic.snapshotFilename(at: now))
        do {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            try Data(markdown.utf8).write(to: file)
        } catch {
            context.showToast(ToastItemModel(id: "dev.snapshot", title: "Couldn\u{2019}t save the terminal output",
                                             description: error.localizedDescription, tone: .error))
            return
        }
        aux.files.offer([file.path], cleanup: { try? FileManager.default.removeItem(at: dir) })
        model.sentNotice = true
        Task {
            try? await Task.sleep(for: .seconds(1.8))
            model.sentNotice = false
        }
    }
}

/// The floating bar's frame: faint until hovered, as the web's `opacity-35 hover:opacity-100`.
private struct DevFullscreenBar<Content: View>: View {
    @ViewBuilder let content: Content
    @State private var hovering = false

    var body: some View {
        content
            .font(.system(size: 11))
            .foregroundStyle(Color(.sRGB, red: 0xeb / 255, green: 0xdb / 255, blue: 0xb2 / 255))
            .padding(.horizontal, 10)
            .padding(.vertical, 4)
            .background(Color(.sRGB, red: 0x1d / 255, green: 0x20 / 255, blue: 0x21 / 255, opacity: 0.9), in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(Color(.sRGB, red: 0x3c / 255, green: 0x38 / 255, blue: 0x36 / 255)))
            .opacity(hovering ? 1 : 0.35)
            .onHover { hovering = $0 }
            .animation(.easeOut(duration: 0.15), value: hovering)
    }
}

private struct DevOverlayButtonStyle: ButtonStyle {
    let filled: Bool

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(filled ? Color(.sRGB, red: 0x3c / 255, green: 0x38 / 255, blue: 0x36 / 255) : .clear, in: RoundedRectangle(cornerRadius: 4))
            .overlay {
                if !filled { RoundedRectangle(cornerRadius: 4).stroke(Color(.sRGB, red: 0x50 / 255, green: 0x49 / 255, blue: 0x45 / 255)) }
            }
            .opacity(configuration.isPressed ? 0.8 : 1)
            .contentShape(Rectangle())
    }
}

/// "Terminal & LazyVim shortcuts" (the web's dialog), grouped by tool.
private struct DevShortcutsSheet: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss
    let groups: [DevTerminalLogic.ShortcutGroup]

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text("Terminal & LazyVim shortcuts").vesperText(.heading, theme)
                Spacer()
                Button { dismiss() } label: { Image(systemName: "xmark") }
                    .buttonStyle(.plain)
                    .foregroundStyle(theme.palette.secondaryText)
                    .keyboardShortcut(.cancelAction)
                    .accessibilityLabel("Close shortcuts")
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)
            Divider().overlay(theme.palette.border)
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    ForEach(groups, id: \.title) { group in
                        VStack(alignment: .leading, spacing: 8) {
                            Text(group.title.uppercased())
                                .font(.system(size: 11, weight: .semibold))
                                .tracking(0.6)
                                .foregroundStyle(theme.palette.tertiaryText)
                            VStack(spacing: 0) {
                                ForEach(Array(group.items.enumerated()), id: \.offset) { index, item in
                                    if index > 0 { Divider().overlay(theme.palette.rowBorder) }
                                    HStack(spacing: 16) {
                                        Text(item.keys).font(.system(size: theme.pointSize(.small), weight: .medium, design: .monospaced))
                                        Spacer(minLength: 8)
                                        Text(item.description)
                                            .foregroundStyle(theme.palette.secondaryText)
                                            .multilineTextAlignment(.trailing)
                                    }
                                    .vesperText(.body, theme)
                                    .padding(.horizontal, 12)
                                    .padding(.vertical, 8)
                                }
                            }
                            .background(theme.palette.surface, in: RoundedRectangle(cornerRadius: 8))
                            .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border))
                        }
                    }
                }
                .padding(.horizontal, 20)
                .padding(.vertical, 16)
            }
        }
        .frame(width: 620)
        .frame(maxHeight: 640)
        .background(theme.swiftUIColor("surface-raised", fallback: theme.palette.surface))
    }
}
