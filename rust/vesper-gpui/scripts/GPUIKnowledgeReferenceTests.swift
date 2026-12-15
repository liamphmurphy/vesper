import AppKit
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("GPUIKnowledgeReference")
struct GPUIKnowledgeReferenceTests {
    private func collectSubviews<T: NSView>(of type: T.Type, in root: NSView) -> [T] {
        var found: [T] = []
        if let match = root as? T {
            found.append(match)
        }
        for sub in root.subviews {
            found.append(contentsOf: collectSubviews(of: type, in: sub))
        }
        return found
    }

    @Test("Capture native destinations in an isolated Mac window",
          arguments: [false, true], ["knowledge", "home", "mission", "library", "workflows", "prs", "war-room", "settings", "scheduled", "reports", "recorder", "learn", "evals", "http", "desktops", "spaces", "chat"])
    func wholeWindow(compact: Bool, page: String) async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let app = AppModel(dataDirectory: dir, stack: nil, devConnection: nil)
        app.openWindowsAutomatically = false
        if page == "settings" {
            guard compact, let destination = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"] else { return }
            let navigation = SettingsNavigation()
            navigation.apply(.pane(pane: .appearance))
            let host = NSHostingController(rootView: SettingsView(aux: app.aux, navigation: navigation))
            host.sizingOptions = []
            let window = NSWindow(contentViewController: host)
            window.isReleasedWhenClosed = false
            window.appearance = NSAppearance(named: .darkAqua)
            window.orderFront(nil)
            defer { window.close() }
            for width: CGFloat in [1280, 860, 780] {
                window.setContentSize(NSSize(width: width, height: 720))
                try await Task.sleep(for: .milliseconds(250))
                let root = try #require(window.contentView?.superview)
                root.layoutSubtreeIfNeeded()
                let rep = try #require(root.bitmapImageRepForCachingDisplay(in: root.bounds))
                root.cacheDisplay(in: root.bounds, to: rep)
                let png = try #require(rep.representation(using: .png, properties: [:]))
                try png.write(to: URL(fileURLWithPath: destination, isDirectory: true)
                    .appendingPathComponent("settings-\(Int(width)).png"))
            }
            return
        }
        let store = app.system.store
        let id = "00000000-1111-2222-3333-444444444444"
        let sample = KnowledgePage(id: id, title: "Design review", path: "Projects/Design review", bodyMd: """
        # Design review

        Compare the **desktop clients** during a normal writing session.

        ## Before release

        - [x] Restore the open tabs
        - [ ] Review [[Release checklist]]
        - [ ] Check keyboard shortcuts
        """, wordCount: 25, versionId: "version-one")
        let table = KnowledgePageTable(rows: [
            KnowledgePageRow(id: id, title: sample.title, path: sample.path ?? sample.title),
            KnowledgePageRow(id: "another", title: "Release checklist", path: "Release checklist")
        ])
        store.setData(table, for: KnowledgeAPI.listPages(includeAgent: false, limit: 200, offset: 0))
        store.setData(table, for: KnowledgeAPI.listPages(includeAgent: false, limit: 16, offset: 0))
        store.setData(sample, for: KnowledgeAPI.getPage(id: id))
        store.setData(HomeSummary(), for: HomeAPI.summary())
        store.setData(API.ListInboxResponse(items: []), for: API.listInbox())
        store.setData(API.ListChatsResponse(chats: [], hasMore: false), for: API.listChats(archived: false))
        store.setData(API.Workflows(workflows: []), for: API.listWorkflows())
        store.setData(API.WorkflowRuns(runs: []), for: API.listWorkflowRuns())
        store.setData(API.ListCustomAppsResponse(apps: []), for: API.listCustomApps())
        store.setData(API.LibraryList(hasMore: false, items: []), for: API.listLibraryItems(kind: .image))
        let path = page == "knowledge" ? "/knowledge/\(id)/design-review" : "/\(page)"
        let tab = app.makeTab(kind: .vesper, path: path)
        tab.state.pageMode = .dark
        tab.state.theme = ThemeTokens(mode: .dark, colors: [
            "bg": "#1E1E1E", "surface": "#262626", "surface-raised": "#2C2C2C",
            "text": "#F1F1F3", "text-secondary": "#B0B0B2", "text-tertiary": "#98989B",
            "accent": "#4197FF", "border": "#424242"
        ])
        app.settings.update { $0.tabs.layout = compact ? .compact : .separate }
        let tabs = [tab, app.makeTab(kind: .vesper, path: "/")]
        let controller = app.makeWindow(tabs: tabs)
        let window = try #require(controller.window)
        defer {
            window.close()
            for item in tabs { item.teardown() }
        }
        window.appearance = NSAppearance(named: .darkAqua)
        let root = try #require(window.contentView?.superview)
        let toolbar = try #require((window.contentViewController as? WindowRootController)?.toolbar)
        let bar = try #require(toolbar.view)
        // The test store is populated locally, with no server connection.
        collectSubviews(of: NSHostingView<OfflineView>.self, in: tab.view).forEach { $0.isHidden = true }
        window.orderFront(nil)
        for width: CGFloat in [1280, 860, 760] {
            window.setContentSize(NSSize(width: width, height: 720))
            root.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(300))
            root.layoutSubtreeIfNeeded()
            #expect(window.toolbar == nil)
            #expect(window.tabbingMode == .disallowed)
            #expect(window.titleVisibility == .hidden)
            #expect(toolbar.tabs.list.count == 2)
            #expect(toolbar.tabs.list.active === tab)
            #expect(toolbar.compact == compact)
            #expect(bar.frame.height == ToolbarController.height)
            #expect(bar.frame.width == window.contentView?.bounds.width)
            #expect(bar.frame.minY == controller.split.view.frame.maxY)
            if let destination = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"], !destination.isEmpty {
                let url = URL(fileURLWithPath: destination, isDirectory: true)
                try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
                let rep = try #require(root.bitmapImageRepForCachingDisplay(in: root.bounds))
                root.cacheDisplay(in: root.bounds, to: rep)
                let png = try #require(rep.representation(using: .png, properties: [:]))
                let layout = compact ? "compact" : "standard"
                try png.write(to: url.appendingPathComponent("\(page)-\(layout)-\(Int(width)).png"))
            }
        }
    }
}
