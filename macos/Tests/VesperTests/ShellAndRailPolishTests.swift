import AppKit
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("ShellAndRailPolish")
struct ShellAndRailPolishTests {
    @Test("hides duplicate section header when sole section repeats navigator title (e.g. Spaces)")
    func hidesRedundantSpacesSectionHeader() {
        let section = NavSection(
            id: "spaces",
            title: "Spaces",
            items: [],
            badge: NavBadge(text: "4")
        )
        let spacesNav = NavModel(id: "spaces", title: "Spaces", sections: [section])
        #expect(SidebarView.hidesRedundantSectionHeader(nav: spacesNav, section: section))

        // Distinct section titles or multi-section navigators keep their section headers.
        let secondSection = NavSection(id: "archived", title: "Archived", items: [])
        let multiNav = NavModel(id: "spaces", title: "Spaces", sections: [section, secondSection])
        #expect(!SidebarView.hidesRedundantSectionHeader(nav: multiNav, section: section))

        let collapsibleSection = NavSection(id: "spaces", title: "Spaces", items: [], collapsible: true)
        let collapsibleNav = NavModel(id: "spaces", title: "Spaces", sections: [collapsibleSection])
        #expect(!SidebarView.hidesRedundantSectionHeader(nav: collapsibleNav, section: collapsibleSection))
    }

    @Test("RailButton shows trailing accent bar and palette tint only when active")
    func railButtonActiveAccentBar() {
        let button = RailButton { _ in }
        let theme = ThemeTokens(mode: .dark)
        let inactive = RailItem(id: "dock.tab:activity", label: "Activity", icon: "activity", status: .accent, active: false)
        button.configure(inactive, theme: theme)
        #expect(!button.isActiveBarVisible)

        let active = RailItem(id: "dock.tab:activity", label: "Activity", icon: "activity", status: .accent, active: true)
        button.configure(active, theme: theme)
        #expect(button.isActiveBarVisible)
    }

    @Test("RailButton uses instant HoverTooltipPresenter with shortcut hints instead of native NSView toolTip")
    func railButtonUsesInstantHoverTooltip() {
        let presenter = HoverTooltipPresenter(requiresKeyWindow: false, verifiesMouseInside: false, delayOverrideMs: 0)
        let window = NSWindow(
            contentRect: NSRect(x: 200, y: 200, width: 400, height: 300),
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        let root = NSView(frame: NSRect(x: 0, y: 0, width: 400, height: 300))
        window.contentView = root

        let button = RailButton(tooltipPresenter: presenter) { _ in }
        button.frame = NSRect(x: 360, y: 120, width: 32, height: 32)
        root.addSubview(button)

        let theme = ThemeTokens(mode: .dark)
        let item = RailItem(id: "settings", label: "Settings", icon: "gear", active: false)
        button.configure(item, theme: theme)
        #expect(button.toolTip == nil)

        let dummyEvent = NSEvent.enterExitEvent(
            with: .mouseEntered,
            location: NSPoint(x: 10, y: 10),
            modifierFlags: [],
            timestamp: 0,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 1,
            trackingNumber: 1,
            userData: nil
        )!
        button.mouseEntered(with: dummyEvent)
        #expect(presenter.isVisible)
        #expect(presenter.currentText == "Settings")
        #expect(presenter.currentHint == "⌘,")

        // Updating the configured item while hovered refreshes the tooltip live.
        let activeTab = RailItem(id: "dock.tab:activity", label: "Activity (working)", icon: "activity", active: true)
        button.configure(activeTab, theme: theme)
        #expect(presenter.currentText == "Activity (working)")
        #expect(presenter.currentHint == "⌘\\")

        button.mouseExited(with: dummyEvent)
        #expect(!presenter.isVisible)
    }

    @Test("WindowRootController preserves toast exit grace window while passing hits through immediately")
    func toastHostAllowsExitTransitionAndPassesHitsThrough() async throws {
        let split = NSSplitViewController()
        let root = WindowRootController(split: split)
        let store = ToastStore()
        root.installToasts(store: store, exitGraceMs: 120)
        _ = root.view
        root.view.frame = NSRect(x: 0, y: 0, width: 800, height: 600)
        root.view.layoutSubtreeIfNeeded()

        #expect(root.isToastHostHidden)

        // Showing a toast reveals the host immediately.
        store.show(ToastItemModel(id: "t1", title: "Saved", tone: .success, durationMs: 5_000))
        for _ in 0..<25 where root.isToastHostHidden {
            try await Task.sleep(for: .milliseconds(20))
        }
        #expect(!root.isToastHostHidden)

        // Dismissing the last toast immediately disables hit-testing while keeping the host visible
        // during the exit transition grace window, then hides it once the animation finishes.
        store.dismissByUser(id: "t1")
        try await Task.sleep(for: .milliseconds(25))
        let hostView = try #require(root.toastHostView)
        #expect(hostView.hitTest(NSPoint(x: 10, y: 10)) == nil)
        if !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion {
            #expect(!root.isToastHostHidden)
        }

        // Poll past the 120ms exit grace window so parallel WKWebView tests on loaded
        // macOS VMs do not cause a timing flake when MainActor scheduling lags briefly.
        for _ in 0..<50 where !root.isToastHostHidden {
            try await Task.sleep(for: .milliseconds(20))
        }
        #expect(root.isToastHostHidden)

        // Showing another toast during exit cancels the scheduled hide.
        store.show(ToastItemModel(id: "t2", title: "Copied", tone: .success, durationMs: 5_000))
        for _ in 0..<25 where root.isToastHostHidden {
            try await Task.sleep(for: .milliseconds(20))
        }
        #expect(!root.isToastHostHidden)
        store.dismissByUser(id: "t2")
        try await Task.sleep(for: .milliseconds(30))
        store.show(ToastItemModel(id: "t3", title: "Pinned", tone: .success, durationMs: 5_000))
        try await Task.sleep(for: .milliseconds(180))
        #expect(!root.isToastHostHidden)
        store.teardown()
    }

    @Test("Every icon used by Sheets, Calendar, Recorder, Mail, and Evals navigators resolves in SidebarIcons.table")
    func newAppsNavigatorIconsResolve() {
        let sheetsNav = SheetsNav.navModel(
            workbooks: [SheetWorkbookSummary(id: "w1", title: "Model", version: 1, sheetCount: 1)],
            activeWorkbook: SheetWorkbook(id: "w1", title: "Model", sheets: [SheetTab(id: "s1", name: "Sheet1")], version: 1),
            pendingProposals: [SheetProposal(id: "p1", workbookId: "w1", summary: "Edit", status: "pending")]
        )
        let calNav = CalendarNav.navModel(
            range: .week,
            dateWindowLabel: "This Week",
            focusState: CalendarFocusState(mode: "Deep Work", active: true),
            search: "",
            events: [CalendarEvent(id: "e1", calendarName: "Work", title: "Sync", startAt: "2026-11-29T10:00:00Z", endAt: "2026-11-29T10:30:00Z")],
            reminders: [
                CalendarReminder(id: "r1", listName: "Inbox", title: "Task 1"),
                CalendarReminder(id: "r2", listName: "Errands", title: "Task 2"),
            ],
            sources: [CalendarSource(id: "src1", kind: "caldav", name: "Fastmail")],
            pendingProposalsCount: 1,
            selectedCalendarName: nil,
            selectedReminderList: nil,
            showCompletedReminders: false,
            showingFreeSlots: false,
            appleAuthSummary: "Connected",
            appleConnected: true
        )
        let recNav = RecorderNav.navModel(
            recordings: [
                MeetingRecording(id: "rec1", title: "Meeting", sourceKind: RecordingSourceKind.meeting.rawValue),
                MeetingRecording(id: "rec2", title: "Memo", sourceKind: RecordingSourceKind.voiceMemo.rawValue),
                MeetingRecording(id: "rec3", title: "D&D", sourceKind: RecordingSourceKind.session.rawValue),
            ],
            selectedId: nil,
            isRecording: true
        )
        let recSearchNav = RecorderNav.navModel(
            recordings: [],
            selectedId: nil,
            isRecording: false,
            search: "dragon",
            searchHits: [RecordingSearchHit(recordingId: "rec3", title: "D&D", snippet: "dragon")]
        )
        let mailNav = MailNav.navModel(
            mailboxes: ["INBOX", "Drafts", "Sent", "Trash", "Archive"],
            triageCountsByFolder: [:],
            drafts: [MailDraft(id: "d1", subject: "Hi", status: MailDraftStatus.pendingApproval.rawValue)],
            selection: .mailbox("INBOX"),
            accountEmail: "liam@example.com",
            accountEnabled: true,
            accountDryRun: false,
            accountConfigured: true,
            smtpSummary: "smtp.example.com:587"
        )
        let evalsNav = EvalsNav.navModel(
            suites: [EvalSuite(id: "ev1", name: "Suite", cases: [EvalCase(id: "c1")])],
            selectedSuiteId: "ev1",
            activeTab: .cases
        )
        let warRoomNav = WarRoomNav.navModel(
            section: .sessions,
            sessions: [WarRoomSession(id: "wr1", title: "DB choice", prompt: "PG vs SQLite", status: "ready")],
            selectedSessionId: "wr1",
            decisions: [WarRoomDecisionEntry(id: "dec1", title: "Use PG", decisionSummary: "Safe", confidencePct: 80, knowledgePath: "Decisions/use-pg", status: "due")],
            selectedDecisionId: nil
        )
        let warRoomLedgerNav = WarRoomNav.navModel(
            section: .ledger,
            sessions: [],
            selectedSessionId: nil,
            decisions: [WarRoomDecisionEntry(id: "dec1", title: "Use PG", decisionSummary: "Safe", confidencePct: 80, knowledgePath: "Decisions/use-pg", status: "due")],
            selectedDecisionId: "dec1"
        )
        let codeGraphNav = CodeGraphNav.navModel(
            repos: [CodeGraphRepo(id: "r1", source: "watched", name: "vesper", localPath: "/tmp/vesper", defaultBranch: "main")],
            selectedRepoId: "r1",
            mode: .architecture,
            packages: [CodeGraphPackageNode(id: "server/internal/warroom", name: "warroom", dir: "server/internal/warroom", language: "go", fileCount: 3, symbolCount: 40, inCycle: true)]
        )
        let dbStudioNav = DBStudioNav.navModel(
            connections: [DBConnection(id: "vesper:local", source: "builtin", name: "Vesper Local Postgres", driver: "postgres", readOnlyDefault: true, readOnlyForced: true)],
            selectedConnectionId: "vesper:local",
            tables: [DBTableSchema(schema: "public", name: "users", kind: "table", rowEstimate: 10)],
            selectedTableId: "public.users",
            savedQueries: [DBSavedQuery(id: "q1", connectionKey: "vesper:local", title: "Count", sqlText: "SELECT 1")],
            selectedQueryId: nil,
            activeTab: .sql
        )

        var iconNames: Set<String> = []
        func collectMenu(_ items: [MenuItem]?) {
            for m in items ?? [] {
                if let icon = m.icon { iconNames.insert(icon) }
                collectMenu(m.children)
            }
        }
        func collect(_ nav: NavModel) {
            for a in nav.actions ?? [] {
                iconNames.insert(a.icon)
                collectMenu(a.menu)
            }
            for f in nav.filters ?? [] {
                if let icon = f.icon { iconNames.insert(icon) }
            }
            for sec in nav.sections {
                for a in sec.actions ?? [] {
                    iconNames.insert(a.icon)
                    collectMenu(a.menu)
                }
                for item in sec.items {
                    if let icon = item.icon { iconNames.insert(icon) }
                    collectMenu(item.contextMenu)
                }
            }
        }

        for nav in [sheetsNav, calNav, recNav, recSearchNav, mailNav, evalsNav, warRoomNav, warRoomLedgerNav, codeGraphNav, dbStudioNav] {
            collect(nav)
        }
        #expect(!iconNames.isEmpty)
        for icon in iconNames {
            #expect(SidebarIcons.table[icon] != nil, "Missing SidebarIcons.table entry for '\(icon)'")
        }
    }

    @Test("RailButton resolves custom palette tokens for active, hover, and idle states")
    func railButtonResolvesCustomPaletteTokens() throws {
        let theme = ThemeTokens(
            mode: .dark,
            colors: [
                "accent": "#E05A47",
                "text": "#F5F2EB",
                "text-secondary": "#8F8B82",
                "selected": "#33221F",
                "hover": "#242220",
            ]
        )

        let active = RailButton.resolvedColors(for: theme, isActive: true, hovering: false, isEnabled: true)
        try assertRGBEqual(active.tint, theme.nsColor("accent", fallback: .controlAccentColor))
        try assertRGBEqual(active.activeBar, theme.nsColor("accent", fallback: .controlAccentColor))
        try assertRGBEqual(active.background, theme.nsColor("selected", fallback: .clear))

        let hovered = RailButton.resolvedColors(for: theme, isActive: false, hovering: true, isEnabled: true)
        try assertRGBEqual(hovered.tint, theme.nsColor("text", fallback: .labelColor))
        try assertRGBEqual(hovered.background, theme.nsColor("hover", fallback: .clear))

        let idle = RailButton.resolvedColors(for: theme, isActive: false, hovering: false, isEnabled: true)
        try assertRGBEqual(idle.tint, theme.nsColor("text-secondary", fallback: .secondaryLabelColor))
        #expect(idle.background == .clear)

        let disabledHover = RailButton.resolvedColors(for: theme, isActive: false, hovering: true, isEnabled: false)
        #expect(disabledHover.background == .clear)

        let button = RailButton { _ in }
        button.configure(RailItem(id: "settings", label: "Settings", icon: "gear", active: true), theme: theme)
        try assertRGBEqual(try #require(button.contentTintColor), theme.nsColor("accent", fallback: .controlAccentColor))
    }

    @Test("Sidebar BadgeView and TabStripView activity dots resolve custom palette tokens")
    func sidebarBadgesAndTabDotsUseCustomPalette() throws {
        let theme = ThemeTokens(
            mode: .dark,
            colors: [
                "accent": "#2E90FA",
                "text-secondary": "#98A2B3",
                "state-done": "#17B26A",
                "state-progress": "#F79009",
                "state-human": "#9E77ED",
                "pill-blocked-fg": "#F04438",
            ]
        )

        try assertRGBEqual(NSColor(BadgeView.toneColor(.accent, theme: theme)), theme.nsColor("accent", fallback: .controlAccentColor))
        try assertRGBEqual(NSColor(BadgeView.toneColor(.neutral, theme: theme)), theme.nsColor("text-secondary", fallback: .secondaryLabelColor))
        try assertRGBEqual(NSColor(BadgeView.toneColor(.done, theme: theme)), theme.nsColor("state-done", fallback: .systemGreen))
        try assertRGBEqual(NSColor(BadgeView.toneColor(.danger, theme: theme)), theme.nsColor("pill-blocked-fg", fallback: .systemRed))

        try assertRGBEqual(NSColor(TabStripView.activityColor(for: .running, theme: theme)), theme.nsColor("accent", fallback: .controlAccentColor))
        try assertRGBEqual(NSColor(TabStripView.activityColor(for: .needsAttention, theme: theme)), theme.nsColor("state-progress", fallback: .systemOrange))
        try assertRGBEqual(NSColor(TabStripView.activityColor(for: .unread, theme: theme)), theme.nsColor("state-human", fallback: .systemPurple))
    }

    @Test("AppModel broadcastAppearance updates open tabs live for the default macOS palette even before settings are saved")
    func broadcastAppearanceUpdatesDefaultMacOSPaletteLive() throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("vesper-default-theme-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let app = AppModel(dataDirectory: tempDir, stack: nil, devConnection: nil)
        #expect(app.settings.settings.appearance == nil)
        #expect(app.settings.settings.effectiveAppearance.palette == "macos")

        let tab = app.makeTab(kind: .vesper, path: "/chat")
        let windowController = app.makeWindow(tabs: [tab])
        defer {
            windowController.window?.close()
            tab.teardown()
        }

        app.broadcastAppearance(system: (accent: "#ff9500", mode: .dark))
        #expect(tab.state.pageMode == .dark)
        #expect(tab.state.theme?.mode == .dark)
        #expect(tab.state.theme?.colors["bg"] == "#1e1e1e")
        #expect(tab.state.theme?.colors["accent"] == PaletteTokens.withSystemAccent(
            PaletteTokens.palette(id: "macos")!.dark,
            accent: "#ff9500",
            mode: .dark
        )["accent"])

        app.broadcastAppearance(system: (accent: "#007aff", mode: .light))
        #expect(tab.state.pageMode == .light)
        #expect(tab.state.theme?.mode == .light)
        #expect(tab.state.theme?.colors["bg"] == "#ffffff")
    }

    private func assertRGBEqual(_ lhs: NSColor, _ rhs: NSColor, tolerance: CGFloat = 0.01) throws {
        let a = try #require(lhs.usingColorSpace(.sRGB))
        let b = try #require(rhs.usingColorSpace(.sRGB))
        #expect(abs(a.redComponent - b.redComponent) < tolerance)
        #expect(abs(a.greenComponent - b.greenComponent) < tolerance)
        #expect(abs(a.blueComponent - b.blueComponent) < tolerance)
        #expect(abs(a.alphaComponent - b.alphaComponent) < tolerance)
    }
}
