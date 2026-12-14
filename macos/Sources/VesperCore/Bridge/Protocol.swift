import Foundation
import VesperClient

// The page-to-shell protocol (version 1). Change it together with its fixtures: add a
// fixture in protocol/native-bridge/. Page messages are decoded; commands are encoded (and
// decodable, for the fixture round-trip test).

public let nativeProtocolVersion = Int(shBrProtocolVersion())

public struct ShellModel: Codable, Sendable, Hashable {
    public var areas: [ShellArea]
    public var apps: [ShellApp]
    public var currentArea: AreaId?

    public init(areas: [ShellArea], apps: [ShellApp], currentArea: AreaId?) {
        self.areas = areas; self.apps = apps; self.currentArea = currentArea
    }

    // currentArea is `AreaId | null`: always present on the wire.
    enum CodingKeys: String, CodingKey { case areas, apps, currentArea }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(areas, forKey: .areas)
        try c.encode(apps, forKey: .apps)
        try c.encode(currentArea, forKey: .currentArea)
    }
}

// MARK: - Native inspector

public struct InspectorPanelContext: Codable, Sendable, Hashable {
    public var active: InspectorPanelSpec?
    public var keepKeys: [String]
    public var path: String?

    public init(active: InspectorPanelSpec? = nil, keepKeys: [String] = [], path: String? = nil) {
        self.active = active; self.keepKeys = keepKeys; self.path = path
    }

    // active is `InspectorPanelSpec | null`: always present on the wire.
    enum CodingKeys: String, CodingKey { case active, keepKeys, path }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(active, forKey: .active)
        try c.encode(keepKeys, forKey: .keepKeys)
        try c.encodeIfPresent(path, forKey: .path)
    }
}

// MARK: - Page -> shell

/// Page → shell. Decoded from `window.webkit.messageHandlers.vesper.postMessage`.
public enum PageMessage: Sendable, Equatable, Decodable {
    case ready(path: String)
    case route(path: String, area: AreaId?)
    /// `menu`: the title's own menu (rename, archive…), on a chevron next to the title.
    case title(title: String, subtitle: String?, menu: [MenuItem]? = nil)
    /// The right rail; nil: the page has none.
    case rail(RailModel?)
    /// The native inspector model; nil: the page has none.
    case inspector(InspectorModel?)
    /// Forwards an interactive event from `/inspector-panel` back to the main page's active dock tab.
    case panelEvent(tabId: String, event: String, payloadJson: String? = nil)
    /// Asks the shell to open an in-app path in the main pane (or a new tab).
    case openInMain(path: String, newTab: Bool = false)
    case shell(ShellModel)
    case navigator(NavModel?)
    case navigatorFallback(active: Bool)
    /// True while a screen wants the whole window (a video in theater mode): the sidebar folds, then comes back.
    case sidebarHidden(Bool)
    case toolbar([ToolbarItem])
    /// background: the page's "#RRGGBB" colour, shown past its edges and behind an unpainted tab.
    /// theme: the palette's resolved colours and text size, for native screens.
    case appearance(mode: ColorMode, background: String? = nil, theme: ThemeTokens? = nil)
    case confirmApproval(requestId: String, scope: ApprovalScope)
    case openWorkspaceMenu(requestId: String, folder: String)
    case contextMenu(requestId: String, items: [MenuItem], x: Double, y: Double)
    /// An "Are you sure?" shown as a sheet on the window; reply ok only for the confirm button.
    case confirm(requestId: String, title: String, body: String?, confirmLabel: String, cancelLabel: String?, destructive: Bool)
    /// A single-line text input sheet on the window; reply ok with `value` when confirmed.
    case prompt(requestId: String, title: String, body: String?, label: String?, value: String?,
                placeholder: String?, confirmLabel: String, cancelLabel: String?, maxLength: Int?)
    case toastShow(id: String, title: String, description: String?, tone: ToastTone, actionLabel: String?, durationMs: Int)
    case toastDismiss(id: String)
    case showShortcuts
    case commandPaletteOpen(request: CommandPaletteRequest?)
    case commandPaletteClose
    case quickLook(items: [QuickLookItem], index: Int?)
    case openCustomAppWindow(slug: String)

    private enum Keys: String, CodingKey {
        case v, type, path, area, title, subtitle, model, active, hidden, items, requestId, scope, folder, x, y, mode, menu
        case body, confirmLabel, cancelLabel, destructive, background, newTab, tokens, textSize
        case tabId, event, payloadJson
        case label, value, placeholder, maxLength, id, description, tone, actionLabel, durationMs, request, index, slug
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        let v = try c.decode(Int.self, forKey: .v)
        guard v == nativeProtocolVersion else {
            throw DecodingError.dataCorruptedError(forKey: .v, in: c, debugDescription: "unsupported protocol version \(v)")
        }
        let type = try c.decode(String.self, forKey: .type)
        switch type {
        case "ready":
            self = .ready(path: try c.decode(String.self, forKey: .path))
        case "route":
            self = .route(path: try c.decode(String.self, forKey: .path), area: try c.decodeIfPresent(AreaId.self, forKey: .area))
        case "title":
            self = .title(title: try c.decode(String.self, forKey: .title), subtitle: try c.decodeIfPresent(String.self, forKey: .subtitle),
                          menu: try c.decodeIfPresent([MenuItem].self, forKey: .menu))
        case "rail":
            self = .rail(try c.decodeIfPresent(RailModel.self, forKey: .model))
        case "inspector":
            self = .inspector(try c.decodeIfPresent(InspectorModel.self, forKey: .model))
        case "panel.event":
            self = .panelEvent(tabId: try c.decode(String.self, forKey: .tabId),
                               event: try c.decode(String.self, forKey: .event),
                               payloadJson: try c.decodeIfPresent(String.self, forKey: .payloadJson))
        case "openInMain":
            self = .openInMain(path: try c.decode(String.self, forKey: .path),
                               newTab: try c.decodeIfPresent(Bool.self, forKey: .newTab) ?? false)
        case "shell":
            self = .shell(try c.decode(ShellModel.self, forKey: .model))
        case "navigator":
            self = .navigator(try c.decodeIfPresent(NavModel.self, forKey: .model))
        case "navigatorFallback":
            self = .navigatorFallback(active: try c.decode(Bool.self, forKey: .active))
        case "sidebarHidden":
            self = .sidebarHidden(try c.decode(Bool.self, forKey: .hidden))
        case "toolbar":
            self = .toolbar(try c.decode([ToolbarItem].self, forKey: .items))
        case "appearance":
            let mode = try c.decode(ColorMode.self, forKey: .mode)
            let tokens = try c.decodeIfPresent([String: String].self, forKey: .tokens)
            let textSize = try c.decodeIfPresent(String.self, forKey: .textSize)
            self = .appearance(
                mode: mode, background: try c.decodeIfPresent(String.self, forKey: .background),
                theme: tokens == nil && textSize == nil ? nil : ThemeTokens(mode: mode, colors: tokens ?? [:], textSize: textSize))
        case "confirmApproval":
            self = .confirmApproval(requestId: try c.decode(String.self, forKey: .requestId), scope: try c.decode(ApprovalScope.self, forKey: .scope))
        case "openWorkspaceMenu":
            self = .openWorkspaceMenu(requestId: try c.decode(String.self, forKey: .requestId), folder: try c.decode(String.self, forKey: .folder))
        case "contextMenu":
            self = .contextMenu(requestId: try c.decode(String.self, forKey: .requestId), items: try c.decode([MenuItem].self, forKey: .items),
                                x: try c.decode(Double.self, forKey: .x), y: try c.decode(Double.self, forKey: .y))
        case "confirm":
            self = .confirm(requestId: try c.decode(String.self, forKey: .requestId), title: try c.decode(String.self, forKey: .title),
                            body: try c.decodeIfPresent(String.self, forKey: .body), confirmLabel: try c.decode(String.self, forKey: .confirmLabel),
                            cancelLabel: try c.decodeIfPresent(String.self, forKey: .cancelLabel),
                            destructive: try c.decodeIfPresent(Bool.self, forKey: .destructive) ?? true)
        case "prompt":
            self = .prompt(requestId: try c.decode(String.self, forKey: .requestId), title: try c.decode(String.self, forKey: .title),
                           body: try c.decodeIfPresent(String.self, forKey: .body), label: try c.decodeIfPresent(String.self, forKey: .label),
                           value: try c.decodeIfPresent(String.self, forKey: .value), placeholder: try c.decodeIfPresent(String.self, forKey: .placeholder),
                           confirmLabel: try c.decode(String.self, forKey: .confirmLabel), cancelLabel: try c.decodeIfPresent(String.self, forKey: .cancelLabel),
                           maxLength: try c.decodeIfPresent(Int.self, forKey: .maxLength))
        case "toast.show":
            self = .toastShow(id: try c.decode(String.self, forKey: .id), title: try c.decode(String.self, forKey: .title),
                              description: try c.decodeIfPresent(String.self, forKey: .description), tone: try c.decode(ToastTone.self, forKey: .tone),
                              actionLabel: try c.decodeIfPresent(String.self, forKey: .actionLabel), durationMs: try c.decode(Int.self, forKey: .durationMs))
        case "toast.dismiss":
            self = .toastDismiss(id: try c.decode(String.self, forKey: .id))
        case "showShortcuts":
            self = .showShortcuts
        case "commandPalette.open":
            self = .commandPaletteOpen(request: try c.decodeIfPresent(CommandPaletteRequest.self, forKey: .request))
        case "commandPalette.close":
            self = .commandPaletteClose
        case "quickLook":
            self = .quickLook(items: try c.decode([QuickLookItem].self, forKey: .items),
                              index: try c.decodeIfPresent(Int.self, forKey: .index))
        case "openCustomAppWindow":
            let slug = try c.decode(String.self, forKey: .slug)
            guard shBrProtocolIsValidCustomAppSlug(slug: slug) else {
                throw DecodingError.dataCorruptedError(forKey: .slug, in: c, debugDescription: "invalid custom app slug \(slug)")
            }
            self = .openCustomAppWindow(slug: slug)
        default:
            throw DecodingError.dataCorruptedError(forKey: .type, in: c, debugDescription: "unknown page message type \(type)")
        }
    }

    /// Decodes a message as handed over by WebKit (a JSON-compatible NSObject graph).
    public static func decode(fromJSONObject object: Any) throws -> PageMessage {
        guard JSONSerialization.isValidJSONObject(object) else {
            throw DecodingError.dataCorrupted(.init(codingPath: [], debugDescription: "not a JSON object"))
        }
        let data = try JSONSerialization.data(withJSONObject: object)
        let validated = try shBrProtocolValidatePageMessage(json: String(decoding: data, as: UTF8.self))
        return try JSONDecoder().decode(PageMessage.self, from: Data(validated.utf8))
    }
}

// MARK: - Shell -> page


/// Shell → page. Encoded to JSON and dispatched as the detail of a "vesper-native" CustomEvent.
public enum NativeCommand: Sendable, Equatable, Codable {
    case navigate(path: String)
    /// `newTab`: the row was ⌘-clicked, so the page opens its href in a new tab. Sent only when true.
    case navActivate(navigatorId: String, itemId: String, newTab: Bool = false)
    case navAction(navigatorId: String, actionId: String, itemId: String? = nil, menuItemId: String? = nil)
    case navPicker(navigatorId: String, pickerId: String, value: String)
    case navFilter(navigatorId: String, filterId: String, value: String, checked: Bool)
    case navSearch(navigatorId: String, searchId: String, value: String)
    case navToggle(navigatorId: String, itemId: String, expanded: Bool)
    case toolbarAction(itemId: String, menuItemId: String? = nil)
    /// An item chosen from the title's menu.
    case titleAction(menuItemId: String)
    /// A right-rail button, or an item from its menu.
    case railAction(itemId: String, menuItemId: String? = nil)
    case inspectorVisibility(open: Bool)
    case inspectorSelectTab(tabId: String)
    case inspectorAction(tabId: String, actionId: String, itemId: String? = nil, menuItemId: String? = nil)
    case inspectorChange(tabId: String, fieldId: String, value: String)
    case inspectorToggle(tabId: String, fieldId: String, checked: Bool)
    case companionContext(CompanionContext)
    case panelContext(InspectorPanelContext)
    case panelEvent(tabId: String, event: String, payloadJson: String? = nil)
    /// macOS's accent colour ("#RRGGBB") and effective appearance, plus optional user appearance preferences.
    case appearance(accent: String, mode: ColorMode, themePref: AppearanceMode? = nil, settingsJson: String? = nil)
    /// `query` only means something for openCommandMenu: the text to open the palette with.
    case command(ShellCommandName, query: String? = nil)
    /// `selectedId`/`value`: `nil` omits the field, `.some(nil)` sends JSON null, `.some("x")` a value.
    case reply(requestId: String, ok: Bool, selectedId: String?? = nil, value: String?? = nil, error: String? = nil)
    case toastEvent(id: String, event: ToastEventKind)
    case paletteOpen(request: CommandPaletteRequest)

    private enum Keys: String, CodingKey {
        case v, type, path, navigatorId, itemId, actionId, menuItemId, pickerId, searchId, filterId, value, expanded, checked, name, query, newTab
        case open, tabId, fieldId, context, event, payloadJson
        case accent, mode, themePref, settingsJson
        case requestId, ok, selectedId, error
        case id, request
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        guard try c.decode(Int.self, forKey: .v) == nativeProtocolVersion else {
            throw DecodingError.dataCorruptedError(forKey: .v, in: c, debugDescription: "unsupported protocol version")
        }
        let type = try c.decode(String.self, forKey: .type)
        switch type {
        case "navigate": self = .navigate(path: try c.decode(String.self, forKey: .path))
        case "nav.activate":
            self = .navActivate(navigatorId: try c.decode(String.self, forKey: .navigatorId), itemId: try c.decode(String.self, forKey: .itemId),
                                newTab: try c.decodeIfPresent(Bool.self, forKey: .newTab) ?? false)
        case "nav.action":
            self = .navAction(navigatorId: try c.decode(String.self, forKey: .navigatorId), actionId: try c.decode(String.self, forKey: .actionId),
                              itemId: try c.decodeIfPresent(String.self, forKey: .itemId), menuItemId: try c.decodeIfPresent(String.self, forKey: .menuItemId))
        case "nav.picker":
            self = .navPicker(navigatorId: try c.decode(String.self, forKey: .navigatorId), pickerId: try c.decode(String.self, forKey: .pickerId), value: try c.decode(String.self, forKey: .value))
        case "nav.filter":
            self = .navFilter(navigatorId: try c.decode(String.self, forKey: .navigatorId), filterId: try c.decode(String.self, forKey: .filterId),
                              value: try c.decode(String.self, forKey: .value), checked: try c.decode(Bool.self, forKey: .checked))
        case "appearance":
            self = .appearance(
                accent: try c.decode(String.self, forKey: .accent),
                mode: try c.decode(ColorMode.self, forKey: .mode),
                themePref: try c.decodeIfPresent(AppearanceMode.self, forKey: .themePref),
                settingsJson: try c.decodeIfPresent(String.self, forKey: .settingsJson)
            )
        case "nav.search":
            self = .navSearch(navigatorId: try c.decode(String.self, forKey: .navigatorId), searchId: try c.decode(String.self, forKey: .searchId), value: try c.decode(String.self, forKey: .value))
        case "nav.toggle":
            self = .navToggle(navigatorId: try c.decode(String.self, forKey: .navigatorId), itemId: try c.decode(String.self, forKey: .itemId), expanded: try c.decode(Bool.self, forKey: .expanded))
        case "toolbar.action":
            self = .toolbarAction(itemId: try c.decode(String.self, forKey: .itemId), menuItemId: try c.decodeIfPresent(String.self, forKey: .menuItemId))
        case "title.action":
            self = .titleAction(menuItemId: try c.decode(String.self, forKey: .menuItemId))
        case "rail.action":
            self = .railAction(itemId: try c.decode(String.self, forKey: .itemId), menuItemId: try c.decodeIfPresent(String.self, forKey: .menuItemId))
        case "inspector.visibility":
            self = .inspectorVisibility(open: try c.decode(Bool.self, forKey: .open))
        case "inspector.selectTab":
            self = .inspectorSelectTab(tabId: try c.decode(String.self, forKey: .tabId))
        case "inspector.action":
            self = .inspectorAction(tabId: try c.decode(String.self, forKey: .tabId), actionId: try c.decode(String.self, forKey: .actionId),
                                    itemId: try c.decodeIfPresent(String.self, forKey: .itemId), menuItemId: try c.decodeIfPresent(String.self, forKey: .menuItemId))
        case "inspector.change":
            self = .inspectorChange(tabId: try c.decode(String.self, forKey: .tabId), fieldId: try c.decode(String.self, forKey: .fieldId), value: try c.decode(String.self, forKey: .value))
        case "inspector.toggle":
            self = .inspectorToggle(tabId: try c.decode(String.self, forKey: .tabId), fieldId: try c.decode(String.self, forKey: .fieldId), checked: try c.decode(Bool.self, forKey: .checked))
        case "companion.context":
            self = .companionContext(try c.decode(CompanionContext.self, forKey: .context))
        case "panel.context":
            self = .panelContext(try c.decode(InspectorPanelContext.self, forKey: .context))
        case "panel.event":
            self = .panelEvent(tabId: try c.decode(String.self, forKey: .tabId),
                               event: try c.decode(String.self, forKey: .event),
                               payloadJson: try c.decodeIfPresent(String.self, forKey: .payloadJson))
        case "command": self = .command(try c.decode(ShellCommandName.self, forKey: .name), query: try c.decodeIfPresent(String.self, forKey: .query))
        case "reply":
            let selected: String??
            if c.contains(.selectedId) {
                selected = .some(try c.decodeIfPresent(String.self, forKey: .selectedId))
            } else {
                selected = nil
            }
            let value: String??
            if c.contains(.value) {
                value = .some(try c.decodeIfPresent(String.self, forKey: .value))
            } else {
                value = nil
            }
            self = .reply(requestId: try c.decode(String.self, forKey: .requestId), ok: try c.decode(Bool.self, forKey: .ok),
                          selectedId: selected, value: value, error: try c.decodeIfPresent(String.self, forKey: .error))
        case "toast.event":
            self = .toastEvent(id: try c.decode(String.self, forKey: .id), event: try c.decode(ToastEventKind.self, forKey: .event))
        case "palette.open":
            self = .paletteOpen(request: try c.decode(CommandPaletteRequest.self, forKey: .request))
        default:
            throw DecodingError.dataCorruptedError(forKey: .type, in: c, debugDescription: "unknown command type \(type)")
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        try c.encode(nativeProtocolVersion, forKey: .v)
        switch self {
        case .navigate(let path):
            try c.encode("navigate", forKey: .type); try c.encode(path, forKey: .path)
        case .navActivate(let nav, let item, let newTab):
            try c.encode("nav.activate", forKey: .type); try c.encode(nav, forKey: .navigatorId); try c.encode(item, forKey: .itemId)
            if newTab { try c.encode(true, forKey: .newTab) }
        case .navAction(let nav, let action, let item, let menuItem):
            try c.encode("nav.action", forKey: .type); try c.encode(nav, forKey: .navigatorId); try c.encode(action, forKey: .actionId)
            try c.encodeIfPresent(item, forKey: .itemId); try c.encodeIfPresent(menuItem, forKey: .menuItemId)
        case .navPicker(let nav, let picker, let value):
            try c.encode("nav.picker", forKey: .type); try c.encode(nav, forKey: .navigatorId); try c.encode(picker, forKey: .pickerId); try c.encode(value, forKey: .value)
        case .navFilter(let nav, let filter, let value, let checked):
            try c.encode("nav.filter", forKey: .type); try c.encode(nav, forKey: .navigatorId); try c.encode(filter, forKey: .filterId)
            try c.encode(value, forKey: .value); try c.encode(checked, forKey: .checked)
        case .appearance(let accent, let mode, let themePref, let settingsJson):
            try c.encode("appearance", forKey: .type)
            try c.encode(accent, forKey: .accent)
            try c.encode(mode, forKey: .mode)
            try c.encodeIfPresent(themePref, forKey: .themePref)
            try c.encodeIfPresent(settingsJson, forKey: .settingsJson)
        case .navSearch(let nav, let search, let value):
            try c.encode("nav.search", forKey: .type); try c.encode(nav, forKey: .navigatorId); try c.encode(search, forKey: .searchId); try c.encode(value, forKey: .value)
        case .navToggle(let nav, let item, let expanded):
            try c.encode("nav.toggle", forKey: .type); try c.encode(nav, forKey: .navigatorId); try c.encode(item, forKey: .itemId); try c.encode(expanded, forKey: .expanded)
        case .toolbarAction(let item, let menuItem):
            try c.encode("toolbar.action", forKey: .type); try c.encode(item, forKey: .itemId); try c.encodeIfPresent(menuItem, forKey: .menuItemId)
        case .titleAction(let menuItem):
            try c.encode("title.action", forKey: .type); try c.encode(menuItem, forKey: .menuItemId)
        case .railAction(let item, let menuItem):
            try c.encode("rail.action", forKey: .type); try c.encode(item, forKey: .itemId); try c.encodeIfPresent(menuItem, forKey: .menuItemId)
        case .inspectorVisibility(let open):
            try c.encode("inspector.visibility", forKey: .type); try c.encode(open, forKey: .open)
        case .inspectorSelectTab(let tabId):
            try c.encode("inspector.selectTab", forKey: .type); try c.encode(tabId, forKey: .tabId)
        case .inspectorAction(let tabId, let actionId, let itemId, let menuItemId):
            try c.encode("inspector.action", forKey: .type); try c.encode(tabId, forKey: .tabId); try c.encode(actionId, forKey: .actionId)
            try c.encodeIfPresent(itemId, forKey: .itemId); try c.encodeIfPresent(menuItemId, forKey: .menuItemId)
        case .inspectorChange(let tabId, let fieldId, let value):
            try c.encode("inspector.change", forKey: .type); try c.encode(tabId, forKey: .tabId); try c.encode(fieldId, forKey: .fieldId); try c.encode(value, forKey: .value)
        case .inspectorToggle(let tabId, let fieldId, let checked):
            try c.encode("inspector.toggle", forKey: .type); try c.encode(tabId, forKey: .tabId); try c.encode(fieldId, forKey: .fieldId); try c.encode(checked, forKey: .checked)
        case .companionContext(let context):
            try c.encode("companion.context", forKey: .type); try c.encode(context, forKey: .context)
        case .panelContext(let context):
            try c.encode("panel.context", forKey: .type); try c.encode(context, forKey: .context)
        case .panelEvent(let tabId, let event, let payloadJson):
            try c.encode("panel.event", forKey: .type); try c.encode(tabId, forKey: .tabId); try c.encode(event, forKey: .event)
            try c.encodeIfPresent(payloadJson, forKey: .payloadJson)
        case .command(let name, let query):
            try c.encode("command", forKey: .type); try c.encode(name, forKey: .name)
            try c.encodeIfPresent(query, forKey: .query)
        case .reply(let requestId, let ok, let selected, let value, let error):
            try c.encode("reply", forKey: .type); try c.encode(requestId, forKey: .requestId); try c.encode(ok, forKey: .ok)
            if let selected { try c.encode(selected, forKey: .selectedId) }
            if let value { try c.encode(value, forKey: .value) }
            try c.encodeIfPresent(error, forKey: .error)
        case .toastEvent(let id, let event):
            try c.encode("toast.event", forKey: .type); try c.encode(id, forKey: .id); try c.encode(event, forKey: .event)
        case .paletteOpen(let request):
            try c.encode("palette.open", forKey: .type); try c.encode(request, forKey: .request)
        }
    }

    /// The JSON text of this command.
    public func jsonString() throws -> String {
        let enc = JSONEncoder()
        enc.outputFormatting = [.withoutEscapingSlashes]
        let raw = String(decoding: try enc.encode(self), as: UTF8.self)
        return try shBrProtocolEncodeCommand(json: raw)
    }
}
