import SwiftUI
import VesperCore

extension EnvironmentValues {
    @Entry var profileClient: APIClient?
}

@MainActor
final class SettingsContext {
    weak var app: Services?
    init(_ services: Services) { app = services }
    var connection: Connection? { app?.connection }
    var store: QueryStore? { app?.store }
    func client() -> APIClient? { app?.client }
    static var isScratchRun: Bool { !(ProcessInfo.processInfo.environment["VESPER_USER_DATA_DIR"] ?? "").isEmpty }
    func openInMainWindow(_ path: String) { DesktopHost.emit(["open": path]) }
    func openExternal(_ url: URL) {
        if ["https", "http"].contains(url.scheme?.lowercased()) { NSWorkspace.shared.open(url) }
    }
}

@MainActor
@Observable
final class SettingsNavigation {
    var selection: SettingsPane = .you
    var searchText = ""
    var personaId: String?
    var memoryFocusId: String?
    var secretsTab: SettingsSecretsTab = .provider
    var secretId: String?
    var spaceId: String?
    var anchor: String?
    var runnerRunId: String?

    func apply(_ destination: SettingsDestination) {
        switch destination {
        case .pane(
            let pane,
            let personaId,
            let memoryFocusId,
            let secretsTab,
            let secretId,
            let spaceId,
            let anchor,
            let runnerRunId
        ):
            self.selection = pane
            self.personaId = personaId
            self.memoryFocusId = memoryFocusId
            self.secretsTab = secretsTab
            self.secretId = secretId
            self.spaceId = spaceId
            self.anchor = anchor
            self.runnerRunId = runnerRunId
        }
    }

    func navigate(_ path: String) {
        if let dest = SettingsRouteResolver.resolve(path) {
            apply(dest)
        }
    }
}

/// GPUI owns the sidebar and routing. Only the requested editor is mounted here.
struct SettingsEditor: View {
    let aux: SettingsContext
    @Bindable var navigation: SettingsNavigation
    var body: some View {
        content.environment(\.profileClient, aux.client())
            .frame(minWidth: 740, minHeight: 520)
    }
    @ViewBuilder var content: some View {
        switch navigation.selection {
        case .appearance:
            if let services = aux.app { SettingsAppearancePane(services: services) }
        case .memory:
            SettingsMemoryPane(aux: aux, navigation: navigation)
        case .promptTemplates:
            SettingsPromptTemplatesPane(aux: aux)
        case .personas:
            SettingsPersonasPane(aux: aux, navigation: navigation)
        case .secrets:
            SettingsSecretsPane(aux: aux, navigation: navigation)
        case .connectors:
            SettingsConnectorsPane(aux: aux)
        case .mail:
            SettingsMailPane(aux: aux)
        case .calendar:
            SettingsCalendarPane(aux: aux)
        case .messagingBridge:
            SettingsMessagingBridgePane(aux: aux)
        case .repositories:
            SettingsRepositoriesPane(aux: aux)
        case .workspace:
            SettingsWorkspacePane(aux: aux, navigation: navigation)
        case .localModels:
            SettingsLocalModelsPane(aux: aux)
        case .runners:
            SettingsRunnersPane(aux: aux, navigation: navigation)
        case .spaces:
            SettingsSpacesPane(aux: aux, navigation: navigation)
        case .general: Form { SettingsServerProfilesSection(aux: aux) }.formStyle(.grouped)
        case .backups: Form { SettingsInstanceMigrateSection(aux: aux) }.formStyle(.grouped)
        default:
            Button("Open in Vesper") { aux.openInMainWindow("/settings/" + navigation.selection.rawValue) }
        }
    }
}

/// Release forms and their drafts when the editor closes, even when reusing its window.
@MainActor
private final class SettingsEditorWindow: NSWindow {
    // The accessory process has no Edit menu. Route standard editing shortcuts
    // to the current text view, including secure fields in the native sheets.
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if event.modifierFlags.intersection(.deviceIndependentFlagsMask) == .command {
            let selector: Selector? = switch event.charactersIgnoringModifiers {
            case "a": #selector(NSText.selectAll(_:))
            case "c": #selector(NSText.copy(_:))
            case "x": #selector(NSText.cut(_:))
            case "v": #selector(NSText.paste(_:))
            case "w": #selector(NSWindow.performClose(_:))
            default: nil
            }
            if let selector, NSApp.sendAction(selector, to: nil, from: self) { return true }
        }
        return super.performKeyEquivalent(with: event)
    }

    override func close() {
        super.close()
        contentViewController = nil
        DesktopHost.emit(["action": "refresh-settings"])
    }
}

extension Services {
    func updateActiveRemoteProfileMetadata(_ profile: ServerProfile) {
        if activeRemoteProfile?.id == profile.id { activeRemoteProfile = profile }
    }

    func updateContributedRunnerSettings(profile: ServerProfile) async {
        guard activeRemoteProfile?.id == profile.id else { return }
        await contributedRunnerSupervisor.updateContributionSettings(profile: profile, client: client,
            dataDirectory: directory, onBattery: power.onBattery)
    }

    // Never rebind existing tabs, pending approvals or encrypted drafts to another server.
    func restartForProfileChange() async {
        let alert = NSAlert()
        alert.messageText = "Restart Vesper to switch servers?"
        alert.informativeText = "Your selection is saved. Open windows stay on the current server until you restart."
        alert.addButton(withTitle: "Restart Vesper")
        alert.addButton(withTitle: "Later")
        if alert.runModal() == .alertFirstButtonReturn, await prepareToQuit() {
            DesktopHost.emit(["action": "restart-app"])
        }
    }

    func openSettingsEditor(_ page: String, destination: String?) {
        guard let pane = SettingsPane(rawValue: page) else { return }
        let navigation = SettingsNavigation()
        navigation.selection = pane
        if let path = destination, let target = SettingsRouteResolver.resolve(path), target.pane == pane {
            navigation.apply(target)
        }
        NSApp.activate()
        let window = settingsWindow ?? SettingsEditorWindow(
            contentRect: NSRect(x: 0, y: 0, width: 910, height: 690),
            styleMask: [.titled, .closable, .miniaturizable, .resizable], backing: .buffered, defer: false)
        window.title = "Vesper Settings"
        window.isReleasedWhenClosed = false
        let view = SettingsEditor(aux: SettingsContext(self), navigation: navigation)
        let host = NSHostingController(rootView: view)
        host.sizingOptions = []
        window.contentViewController = host
        window.minSize = NSSize(width: 740, height: 520)
        if settingsWindow == nil { window.center() }
        settingsWindow = window
        window.makeKeyAndOrderFront(nil)
    }
}
