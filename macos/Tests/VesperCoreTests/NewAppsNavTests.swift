import Foundation
import Testing
@testable import VesperCore

@Suite("NewAppsNav")
struct NewAppsNavTests {
    // MARK: - SheetsNav

    @Test("SheetsNav hub lists filtered workbooks and handles open/new/delete commands")
    func sheetsNavHub() {
        let wb1 = SheetWorkbookSummary(id: "wb-1", title: "Q4 Budget", description: "Ops model", version: 3, sheetCount: 2, sheetNames: ["Summary", "Costs"])
        let wb2 = SheetWorkbookSummary(id: "wb-2", title: "D&D Loot", description: "Umbra party", version: 1, sheetCount: 1, sheetNames: ["Items"])

        let nav = SheetsNav.navModel(workbooks: [wb1, wb2], search: "budget")
        #expect(nav.id == SheetsNav.navId)
        #expect(nav.title == "Sheets")
        #expect(nav.sections.count == 1)
        #expect(nav.sections[0].items.count == 1)
        #expect(nav.sections[0].items[0].id == "wb:wb-1")
        #expect(nav.selectedId == nil)

        #expect(SheetsNav.action(for: .navAction(navigatorId: SheetsNav.navId, actionId: SheetsNav.newWorkbookActionId, itemId: nil, menuItemId: nil)) == .newWorkbook)
        #expect(SheetsNav.action(for: .navActivate(navigatorId: SheetsNav.navId, itemId: "wb:wb-1", newTab: true)) == .openWorkbook(id: "wb-1", newTab: true))
        #expect(SheetsNav.action(for: .navAction(navigatorId: SheetsNav.navId, actionId: SheetsNav.deleteWorkbookMenuId, itemId: "wb:wb-2", menuItemId: nil)) == .deleteWorkbook(id: "wb-2"))
        #expect(SheetsNav.action(for: .navSearch(navigatorId: SheetsNav.navId, searchId: SheetsNav.searchId, value: "ops")) == .search("ops"))
    }

    @Test("SheetsNav editor exposes sheet tabs, pending proposals, and workbook switcher")
    func sheetsNavEditor() {
        let workbook = SheetWorkbook(
            id: "wb-1",
            title: "Q4 Budget",
            sheets: [
                SheetTab(id: "s1", name: "Summary", cells: ["A1": SheetCell(raw: "Revenue")]),
                SheetTab(id: "s2", name: "Assumptions", cells: [:]),
            ],
            version: 4
        )
        let proposal = SheetProposal(
            id: "prop-1",
            workbookId: "wb-1",
            summary: "Update Q4 growth",
            status: "pending",
            diff: [SheetCellDiff(sheet: "Summary", cell: "B2", oldRaw: "10", newRaw: "12")]
        )
        let summary = SheetWorkbookSummary(id: "wb-1", title: "Q4 Budget", version: 4, sheetCount: 2)

        let nav = SheetsNav.navModel(
            workbooks: [summary],
            activeWorkbook: workbook,
            activeSheetIndex: 1,
            pendingProposals: [proposal]
        )

        #expect(nav.sections.map(\.id) == ["workbook-sheets", "proposals", "workbooks"])
        #expect(nav.selectedId == "sheet:1")
        #expect(nav.sections[0].items.map(\.title) == ["Summary", "Assumptions"])
        #expect(nav.sections[0].items[0].trailing == "1")
        #expect(nav.sections[1].badge == NavBadge(text: "1", tone: .human))
        #expect(nav.sections[2].items.first?.id == SheetsNav.hubItemId)
        #expect(nav.sections[2].items.first?.href == "/knowledge?kind=sheet")

        #expect(SheetsNav.action(for: .navActivate(navigatorId: SheetsNav.navId, itemId: "sheet:0", newTab: false)) == .selectSheet(index: 0))
        #expect(SheetsNav.action(for: .navActivate(navigatorId: SheetsNav.navId, itemId: "proposal:prop-1", newTab: false)) == .focusProposal(id: "prop-1"))
        #expect(SheetsNav.action(for: .navActivate(navigatorId: SheetsNav.navId, itemId: SheetsNav.hubItemId, newTab: false)) == .openHub(newTab: false))
        #expect(SheetsNav.action(for: .navAction(navigatorId: SheetsNav.navId, actionId: SheetsNav.addSheetActionId, itemId: nil, menuItemId: nil)) == .addSheet)
        #expect(SheetsNav.action(for: .navAction(navigatorId: SheetsNav.navId, actionId: SheetsNav.importCSVActionId, itemId: nil, menuItemId: nil)) == .importCSV)
        #expect(SheetsNav.action(for: .navAction(navigatorId: SheetsNav.navId, actionId: SheetsNav.exportCSVActionId, itemId: nil, menuItemId: nil)) == .exportCSV)
    }

    // MARK: - CalendarNav

    @Test("CalendarNav builds segmented range picker, focus filter, calendars, reminders, and sources")
    func calendarNavModelAndActions() {
        let now = Date(timeIntervalSince1970: 1_764_460_800)
        let events = [
            CalendarEvent(id: "e1", calendarName: "Work", title: "Standup", startAt: "2025-11-30T10:00:00Z", endAt: "2025-11-30T10:30:00Z"),
            CalendarEvent(id: "e2", calendarName: "Personal", title: "Tennis", startAt: "2025-11-30T17:00:00Z", endAt: "2025-11-30T18:00:00Z"),
            CalendarEvent(id: "e3", calendarName: "Work", title: "Cancelled", startAt: "2025-11-30T12:00:00Z", endAt: "2025-11-30T13:00:00Z", status: "cancelled"),
        ]
        let reminders = [
            CalendarReminder(id: "r1", listName: "Inbox", title: "Overdue task", dueAt: "2025-11-29T10:00:00Z", completed: false),
            CalendarReminder(id: "r2", listName: "Errands", title: "Buy milk", completed: false),
        ]
        let sources = [
            CalendarSource(id: "s1", kind: "caldav", name: "Fastmail", enabled: true),
        ]
        let focus = CalendarFocusState(mode: "Deep Work", active: true, suppressNotifications: true)

        let nav = CalendarNav.navModel(
            range: .week,
            dateWindowLabel: "Nov 30 – Dec 6",
            focusState: focus,
            search: "",
            events: events,
            reminders: reminders,
            sources: sources,
            pendingProposalsCount: 2,
            selectedCalendarName: "Work",
            selectedReminderList: nil,
            showCompletedReminders: false,
            showingFreeSlots: true,
            appleAuthSummary: "Cal: Connected · Rem: Connected",
            appleConnected: true,
            now: now
        )

        #expect(nav.id == CalendarNav.navId)
        #expect(nav.picker?.value == "week")
        #expect(nav.picker?.options.map(\.label) == ["Day", "Week"])
        #expect(nav.filters?.first?.options.first(where: { $0.value == "Deep Work" })?.checked == true)
        #expect(nav.selectedId == "cal:Work")
        #expect(nav.sections.map(\.id) == ["schedule", "reminders", "sources"])
        // Cancelled event excluded from calendar counts: All = 2, Personal = 1, Work = 1
        #expect(nav.sections[0].items.first(where: { $0.id == CalendarNav.allCalendarsItemId })?.trailing == "2")
        #expect(nav.sections[0].items.first(where: { $0.id == CalendarNav.proposalsItemId })?.badge == NavBadge(text: "2", tone: .human))
        // Reminders section shows overdue danger badge and per-list filters
        #expect(nav.sections[1].items.first?.badge == NavBadge(text: "1", tone: .danger))
        #expect(nav.sections[1].items.contains { $0.id == "rem:list:Errands" })
        // Sources section includes Apple EventKit + CalDAV
        #expect(nav.sections[2].items.count == 2)

        #expect(CalendarNav.action(for: .navPicker(navigatorId: CalendarNav.navId, pickerId: CalendarNav.rangePickerId, value: "day")) == .setRange(.day))
        #expect(CalendarNav.action(for: .navFilter(navigatorId: CalendarNav.navId, filterId: CalendarNav.focusFilterId, value: "Personal", checked: true)) == .setFocus(.personal))
        #expect(CalendarNav.action(for: .navAction(navigatorId: CalendarNav.navId, actionId: CalendarNav.prevRangeActionId, itemId: nil, menuItemId: nil)) == .shiftAnchor(-1))
        #expect(CalendarNav.action(for: .navAction(navigatorId: CalendarNav.navId, actionId: CalendarNav.todayActionId, itemId: nil, menuItemId: nil)) == .jumpToday)
        #expect(CalendarNav.action(for: .navAction(navigatorId: CalendarNav.navId, actionId: CalendarNav.nextRangeActionId, itemId: nil, menuItemId: nil)) == .shiftAnchor(1))
        #expect(CalendarNav.action(for: .navAction(navigatorId: CalendarNav.navId, actionId: CalendarNav.newMenuActionId, itemId: nil, menuItemId: CalendarNav.newReminderMenuId)) == .newReminder)
        #expect(CalendarNav.action(for: .navActivate(navigatorId: CalendarNav.navId, itemId: "cal:Personal", newTab: false)) == .selectCalendar("Personal"))
        #expect(CalendarNav.action(for: .navActivate(navigatorId: CalendarNav.navId, itemId: CalendarNav.freeSlotsItemId, newTab: false)) == .toggleFreeSlots)
        #expect(CalendarNav.action(for: .navActivate(navigatorId: CalendarNav.navId, itemId: "rem:list:Errands", newTab: false)) == .selectReminderList("Errands"))
        #expect(CalendarNav.action(for: .navActivate(navigatorId: CalendarNav.navId, itemId: CalendarNav.appleSourceItemId, newTab: false)) == .syncApple)
    }

    // MARK: - RecorderNav

    @Test("RecorderNav switches between history list and transcript search matches and tracks live REC state")
    func recorderNavModelAndActions() {
        let rec = MeetingRecording(
            id: "rec-1",
            title: "Architecture Sync",
            sourceKind: RecordingSourceKind.meeting.rawValue,
            durationMs: 125_000,
            hasSystemAudio: true,
            knowledgePagePath: "Meetings/Architecture Sync.md"
        )

        let idleNav = RecorderNav.navModel(recordings: [rec], selectedId: "rec-1", isRecording: false)
        #expect(idleNav.id == RecorderNav.navId)
        #expect(idleNav.selectedId == "rec:rec-1")
        #expect(idleNav.sections.map(\.id) == ["capture", "recordings"])
        #expect(idleNav.sections[1].items[0].trailing == "02:05")
        #expect(idleNav.sections[1].items[0].status == .done)

        let liveNav = RecorderNav.navModel(recordings: [rec], selectedId: "rec-1", isRecording: true, elapsedMs: 65_000)
        #expect(liveNav.selectedId == RecorderNav.newRecordingItemId)
        #expect(liveNav.sections[0].items[0].badge == NavBadge(text: "REC", tone: .danger))
        #expect(liveNav.sections[0].items[0].trailing == "01:05")

        let hit = RecordingSearchHit(
            recordingId: "rec-1",
            title: "Architecture Sync",
            snippet: "we should migrate to EventKit nonisolated",
            segment: RecordingTranscriptSegment(id: "seg-42", startMs: 90_000, speaker: "Me", text: "...")
        )
        let searchNav = RecorderNav.navModel(
            recordings: [rec],
            selectedId: nil,
            isRecording: false,
            search: "EventKit",
            searchHits: [hit]
        )
        #expect(searchNav.sections.map(\.id) == ["capture", "matches"])
        #expect(searchNav.sections[1].items[0].trailing == "[01:30]")

        #expect(RecorderNav.action(for: .navAction(navigatorId: RecorderNav.navId, actionId: RecorderNav.toggleRecordActionId, itemId: nil, menuItemId: nil)) == .toggleRecord)
        #expect(RecorderNav.action(for: .navActivate(navigatorId: RecorderNav.navId, itemId: RecorderNav.newRecordingItemId, newTab: false)) == .openCapture)
        #expect(RecorderNav.action(for: .navActivate(navigatorId: RecorderNav.navId, itemId: "rec:rec-1", newTab: false)) == .selectRecording(id: "rec-1"))
        #expect(RecorderNav.action(for: .navActivate(navigatorId: RecorderNav.navId, itemId: "hit:rec-1|seg-42", newTab: false)) == .selectSearchHit(recordingId: "rec-1", segmentId: "seg-42"))
        #expect(RecorderNav.action(for: .navAction(navigatorId: RecorderNav.navId, actionId: RecorderNav.deleteRecordingMenuId, itemId: "rec:rec-1", menuItemId: nil)) == .deleteRecording(id: "rec-1"))
    }

    // MARK: - MailNav

    @Test("MailNav lists mailboxes, drafts with pending approval badge, and account status")
    func mailNavModelAndActions() {
        let drafts = [
            MailDraft(id: "d1", subject: "Follow up", status: MailDraftStatus.pendingApproval.rawValue),
            MailDraft(id: "d2", subject: "Receipt", status: MailDraftStatus.sent.rawValue),
        ]
        let nav = MailNav.navModel(
            mailboxes: ["INBOX", "Drafts", "Sent", "Archive"],
            triageCountsByFolder: ["INBOX": 5, "Archive": 2],
            drafts: drafts,
            selection: .drafts(.pendingApproval),
            accountEmail: "liam@example.com",
            accountEnabled: true,
            accountDryRun: false,
            accountConfigured: true,
            smtpSummary: "smtp.fastmail.com:587"
        )

        #expect(nav.id == MailNav.navId)
        #expect(nav.selectedId == "drafts:pending_approval")
        #expect(nav.sections.map(\.id) == ["mailboxes", "drafts", "account"])
        #expect(nav.sections[0].items.first?.trailing == "5")
        #expect(nav.sections[1].items.first(where: { $0.id == "drafts:pending_approval" })?.badge == NavBadge(text: "1", tone: .human))
        #expect(nav.sections[2].items[0].title == "liam@example.com")
        #expect(nav.sections[2].items[0].status == .done)

        #expect(MailNav.action(for: .navAction(navigatorId: MailNav.navId, actionId: MailNav.composeActionId, itemId: nil, menuItemId: nil)) == .compose)
        #expect(MailNav.action(for: .navAction(navigatorId: MailNav.navId, actionId: MailNav.settingsActionId, itemId: nil, menuItemId: nil)) == .openSettings)
        #expect(MailNav.action(for: .navActivate(navigatorId: MailNav.navId, itemId: "mailbox:Archive", newTab: false)) == .select(.mailbox("Archive")))
        #expect(MailNav.action(for: .navActivate(navigatorId: MailNav.navId, itemId: MailNav.allDraftsItemId, newTab: false)) == .select(.drafts(nil)))
        #expect(MailNav.action(for: .navActivate(navigatorId: MailNav.navId, itemId: "drafts:sent", newTab: false)) == .select(.drafts(.sent)))
        #expect(MailNav.action(for: .navActivate(navigatorId: MailNav.navId, itemId: MailNav.accountItemId, newTab: false)) == .openSettings)
    }

    // MARK: - EvalsNav

    @Test("EvalsNav builds segmented Cases/Runs/Compare picker, filtered suites, and context menu actions")
    func evalsNavModelAndActions() {
        let s1 = EvalSuite(id: "ev-1", name: "Coding Accuracy", description: "Go & Swift", cases: [EvalCase(id: "c1"), EvalCase(id: "c2")])
        let s2 = EvalSuite(id: "ev-2", name: "Tone & Voice", description: "Persona rubric", cases: [EvalCase(id: "c3")])

        let nav = EvalsNav.navModel(suites: [s1, s2], selectedSuiteId: "ev-1", activeTab: .compare, search: "coding")
        #expect(nav.id == EvalsNav.navId)
        #expect(nav.picker?.value == "compare")
        #expect(nav.picker?.options.map(\.label) == ["Cases", "Runs", "Compare"])
        #expect(nav.selectedId == "suite:ev-1")
        #expect(nav.sections[0].items.count == 1)
        #expect(nav.sections[0].items[0].trailing == "2")

        #expect(EvalsNav.action(for: .navAction(navigatorId: EvalsNav.navId, actionId: EvalsNav.newSuiteActionId, itemId: nil, menuItemId: nil)) == .newSuite)
        #expect(EvalsNav.action(for: .navPicker(navigatorId: EvalsNav.navId, pickerId: EvalsNav.tabPickerId, value: "runs")) == .selectTab(.runs))
        #expect(EvalsNav.action(for: .navActivate(navigatorId: EvalsNav.navId, itemId: "suite:ev-2", newTab: false)) == .selectSuite(id: "ev-2"))
        #expect(EvalsNav.action(for: .navAction(navigatorId: EvalsNav.navId, actionId: EvalsNav.runSuiteMenuId, itemId: "suite:ev-1", menuItemId: nil)) == .runSuite(id: "ev-1"))
        #expect(EvalsNav.action(for: .navAction(navigatorId: EvalsNav.navId, actionId: EvalsNav.deleteSuiteMenuId, itemId: "suite:ev-1", menuItemId: nil)) == .deleteSuite(id: "ev-1"))
    }
}
