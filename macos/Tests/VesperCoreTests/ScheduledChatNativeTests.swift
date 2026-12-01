import Foundation
import XCTest
@testable import VesperCore

final class ScheduledChatNativeTests: XCTestCase {
    private static let fixedNow = ISO8601DateFormatter().date(from: "2026-12-01T16:30:00Z")!
    private static var utcCalendar: Calendar {
        var cal = Calendar(identifier: .gregorian)
        cal.timeZone = TimeZone(secondsFromGMT: 0)!
        return cal
    }

    private func makeSummary(
        id: String = "task-1",
        name: String = "Morning Engineering Brief",
        frequency: API.ChatScheduledTaskSummary.Frequency = .daily,
        weekdays: [Int] = [],
        monthDay: Int = 1,
        atTime: String = "08:00",
        cron: String = "",
        enabled: Bool = true,
        freshContextPerRun: Bool = true,
        isPersistentThread: Bool = true,
        lastRunAt: String? = "2026-12-01T16:00:00Z",
        lastRunState: API.ChatScheduledTaskSummary.LastRunState? = .done,
        lastRunError: String? = nil,
        nextRunAt: String? = "2026-12-02T16:00:00Z"
    ) -> API.ChatScheduledTaskSummary {
        API.ChatScheduledTaskSummary(
            atTime: atTime,
            cron: cron,
            enabled: enabled,
            frequency: frequency,
            freshChatPerRun: false,
            freshContextPerRun: freshContextPerRun,
            id: id,
            isPersistentThread: isPersistentThread,
            lastRunAt: lastRunAt,
            lastRunError: lastRunError,
            lastRunState: lastRunState,
            monthDay: monthDay,
            name: name,
            nextRunAt: nextRunAt,
            revision: 1,
            timezone: "America/New_York",
            weekdays: weekdays
        )
    }

    func testChatNavScheduledSectionDedupesGroupsAndBadgesCorrectly() {
        let runningTask = makeSummary(
            id: "t-run",
            name: "PR Digest",
            frequency: .weekly,
            weekdays: [1, 2, 3, 4, 5],
            atTime: "09:00",
            lastRunAt: "2026-12-01T16:28:30Z",
            lastRunState: .running
        )
        let failedTask = makeSummary(
            id: "t-fail",
            name: "Nightly Backup",
            atTime: "02:00",
            lastRunAt: "2026-12-01T10:00:00Z",
            lastRunState: .failed,
            lastRunError: "GitHub token expired"
        )
        let unreadTask = makeSummary(
            id: "t-unread",
            name: "Morning Brief",
            atTime: "08:00",
            lastRunAt: "2026-12-01T16:00:00Z",
            lastRunState: .done
        )

        let pinnedRegular = ChatNav.ChatRow(
            id: "c-pin",
            title: "Architecture Notes",
            pinned: true,
            lastMessageAt: "2026-12-01T15:00:00Z",
            createdAt: "2026-12-01T12:00:00Z"
        )
        let todayRegular = ChatNav.ChatRow(
            id: "c-today",
            title: "Quick Question",
            lastMessageAt: "2026-12-01T16:10:00Z",
            createdAt: "2026-12-01T16:00:00Z"
        )
        let schedUnread = ChatNav.ChatRow(
            id: "c-sched-1",
            title: "Morning Brief",
            unread: 2,
            lastMessageAt: "2026-12-01T16:00:00Z",
            createdAt: "2026-11-20T08:00:00Z",
            spaceId: "sp-1",
            spaceName: "Vesper",
            scheduledTask: unreadTask
        )
        let schedRunning = ChatNav.ChatRow(
            id: "c-sched-2",
            title: "PR Digest",
            state: "running",
            lastMessageAt: "2026-12-01T16:29:00Z",
            createdAt: "2026-11-20T09:00:00Z",
            scheduledTask: runningTask
        )
        let schedFailed = ChatNav.ChatRow(
            id: "c-sched-3",
            title: "Nightly Backup",
            lastMessageAt: "2026-12-01T10:00:00Z",
            createdAt: "2026-11-20T02:00:00Z",
            scheduledTask: failedTask
        )

        var input = ChatNav.Input()
        // Include schedUnread in BOTH chats and scheduledChats to prove deduping out of Today.
        input.chats = [pinnedRegular, todayRegular, schedUnread]
        input.scheduledChats = [schedUnread, schedRunning, schedFailed]
        input.activeScheduledTaskCount = 3
        input.now = Self.fixedNow
        input.calendar = Self.utcCalendar

        let nav = ChatNav.model(input)
        XCTAssertEqual(nav.sections.map(\.id), ["chats-pinned", ChatNav.scheduledSectionId, "chats-today"])

        let schedSection = nav.sections[1]
        XCTAssertEqual(schedSection.collapsible, true)
        // unread (c-sched-1) + failed (c-sched-3) = 2 new
        XCTAssertEqual(schedSection.badge, NavBadge(text: "2 new", tone: .accent))
        XCTAssertEqual(schedSection.items.map(\.id), ["c-sched-2", "c-sched-1", "c-sched-3", ChatNav.allSchedulesItemId])

        let liveItem = schedSection.items[0]
        XCTAssertEqual(liveItem.status, .done)
        XCTAssertEqual(liveItem.badge, NavBadge(text: "Live", tone: .done))
        XCTAssertEqual(liveItem.subtitle, "Running now · 1m 30s")

        let unreadItem = schedSection.items[1]
        XCTAssertEqual(unreadItem.badge, NavBadge(text: "2", tone: .human))
        XCTAssertEqual(unreadItem.subtitle, "Daily 8:00 AM · Vesper")

        let failedItem = schedSection.items[2]
        XCTAssertEqual(failedItem.status, .danger)
        XCTAssertEqual(failedItem.badge, NavBadge(text: "!", tone: .danger))
        XCTAssertTrue(failedItem.subtitle?.contains("GitHub token expired") == true)

        let allItem = schedSection.items[3]
        XCTAssertEqual(allItem.title, "All Schedules")
        XCTAssertEqual(allItem.trailing, "3 active")

        // Today should only contain the regular chat, not the persistent scheduled chat.
        XCTAssertEqual(nav.sections[2].items.map(\.id), ["c-today"])

        // Opening the unread scheduled chat clears it from the rollup badge count.
        input.viewedChatId = "c-sched-1"
        let openNav = ChatNav.model(input)
        XCTAssertEqual(openNav.sections[1].badge, NavBadge(text: "1 new", tone: .accent))
    }

    func testChatNavMapsScheduledActions() {
        XCTAssertEqual(
            ChatNav.action(for: .navAction(navigatorId: ChatNav.id, actionId: ChatNav.newScheduledAction, itemId: nil, menuItemId: nil)),
            .newScheduledChat
        )
        XCTAssertEqual(
            ChatNav.action(for: .navAction(navigatorId: ChatNav.id, actionId: ChatNav.viewAction, itemId: nil, menuItemId: ChatNav.viewAllSchedules)),
            .openAllSchedules(newTab: false)
        )
        XCTAssertEqual(
            ChatNav.action(for: .navActivate(navigatorId: ChatNav.id, itemId: ChatNav.allSchedulesItemId, newTab: true)),
            .openAllSchedules(newTab: true)
        )
        XCTAssertEqual(
            ChatNav.action(for: .navAction(navigatorId: ChatNav.id, actionId: ChatNav.MenuAction.runScheduledNow, itemId: "c-1", menuItemId: nil)),
            .runScheduledNow(chatId: "c-1")
        )
        XCTAssertEqual(
            ChatNav.action(for: .navAction(navigatorId: ChatNav.id, actionId: ChatNav.MenuAction.toggleScheduledEnabled, itemId: "c-1", menuItemId: nil)),
            .toggleScheduledEnabled(chatId: "c-1")
        )
        XCTAssertEqual(
            ChatNav.action(for: .navAction(navigatorId: ChatNav.id, actionId: ChatNav.MenuAction.editSchedule, itemId: "c-1", menuItemId: nil)),
            .editSchedule(chatId: "c-1")
        )
    }

    func testStripContextRemovesScheduledPromptNote() {
        let raw = "Summarize overnight PRs and CI status." + ChatContextMarker.scheduledPromptNote
        let stripped = ChatTranscriptLogic.stripContext(raw)
        XCTAssertEqual(stripped.typedBody, "Summarize overnight PRs and CI status.")
    }

    func testScheduledLogicFormattingDividerAndStats() {
        XCTAssertEqual(ScheduledLogic.compactCadence(frequency: "daily", weekdays: [], monthDay: 1, atTime: "08:00", cron: ""), "Daily 8:00 AM")
        XCTAssertEqual(ScheduledLogic.compactCadence(frequency: "weekly", weekdays: [1, 2, 3, 4, 5], monthDay: 1, atTime: "09:30", cron: ""), "Weekdays 9:30 AM")
        XCTAssertEqual(ScheduledLogic.compactCadence(frequency: "weekly", weekdays: [0, 6], monthDay: 1, atTime: "10:00", cron: ""), "Weekends 10:00 AM")
        XCTAssertEqual(ScheduledLogic.compactCadence(frequency: "monthly", weekdays: [], monthDay: 15, atTime: "14:00", cron: ""), "15th · 2:00 PM")
        XCTAssertEqual(ScheduledLogic.compactCadence(frequency: "cron", weekdays: [], monthDay: 1, atTime: "08:00", cron: "*/15 * * * *"), "*/15 * * * *")

        XCTAssertEqual(ScheduledLogic.shortUntil("2026-12-01T16:30:30Z", now: Self.fixedNow), "now")
        XCTAssertEqual(ScheduledLogic.shortUntil("2026-12-01T16:55:00Z", now: Self.fixedNow), "25m")
        XCTAssertEqual(ScheduledLogic.shortUntil("2026-12-02T06:30:00Z", now: Self.fixedNow), "14h")
        XCTAssertEqual(ScheduledLogic.shortUntil("2026-12-04T16:30:00Z", now: Self.fixedNow), "3d")

        XCTAssertEqual(
            ScheduledLogic.runDurationLabel(startedAt: "2026-12-01T16:00:00Z", finishedAt: "2026-12-01T16:00:38Z"),
            "38s"
        )
        XCTAssertEqual(
            ScheduledLogic.runDurationLabel(startedAt: "2026-12-01T16:00:00Z", finishedAt: "2026-12-01T16:02:14Z"),
            "2m 14s"
        )

        let doneRun = API.ChatMessageScheduledRun(
            costMicros: 40_000,
            finishedAt: "2026-12-01T16:00:38Z",
            freshContext: true,
            id: "r-1",
            startedAt: "2026-12-01T16:00:00Z",
            state: .done,
            taskId: "t-1",
            trigger: .schedule
        )
        let summary = ScheduledLogic.runDividerSummary(doneRun, now: Self.fixedNow, calendar: Self.utcCalendar)
        XCTAssertTrue(summary.contains("Scheduled run"))
        XCTAssertTrue(summary.contains("Fresh context"))
        XCTAssertTrue(summary.contains("38s"))
        XCTAssertTrue(summary.contains("$0.04"))

        // Follow-up counts per scheduled run block.
        let trigger1 = API.ChatMessage(bodyMd: "Brief", createdAt: "2026-12-01T08:00:00Z", id: "m-1", role: .user, scheduledRun: doneRun, seq: 1)
        let reply1 = API.ChatMessage(bodyMd: "Here it is", createdAt: "2026-12-01T08:00:38Z", id: "m-2", role: .assistant, seq: 2)
        let follow1 = API.ChatMessage(bodyMd: "Tell me more", createdAt: "2026-12-01T08:05:00Z", id: "m-3", role: .user, seq: 3)
        let follow2 = API.ChatMessage(bodyMd: "And tests?", createdAt: "2026-12-01T08:07:00Z", id: "m-4", role: .user, seq: 4)
        let trigger2 = API.ChatMessage(bodyMd: "Brief", createdAt: "2026-12-01T16:00:00Z", id: "m-5", role: .user, scheduledRun: doneRun, seq: 5)
        let counts = ScheduledLogic.followUpCountsByRunMessageId(messages: [trigger1, reply1, follow1, follow2, trigger2])
        XCTAssertEqual(counts, ["m-1": 2, "m-5": 0])

        // 30d run stats ignore older runs.
        let runs: [API.ScheduledRun] = [
            API.ScheduledRun(costMicros: 50_000, error: "", finishedAt: "2026-12-01T16:00:30Z", freshContext: true, id: "r1", startedAt: "2026-12-01T16:00:00Z", state: .done, summary: "All good", trigger: .schedule),
            API.ScheduledRun(costMicros: 30_000, error: "Auth expired", finishedAt: "2026-11-30T16:00:30Z", freshContext: true, id: "r2", startedAt: "2026-11-30T16:00:00Z", state: .failed, summary: "", trigger: .manual),
            API.ScheduledRun(costMicros: 90_000, error: "", finishedAt: "2026-10-01T16:00:30Z", freshContext: true, id: "r3", startedAt: "2026-10-01T16:00:00Z", state: .done, summary: "Old", trigger: .schedule),
        ]
        let stats = ScheduledLogic.recentRunStats(runs, now: Self.fixedNow)
        XCTAssertEqual(stats.totalRuns, 2)
        XCTAssertEqual(stats.passedRuns, 1)
        XCTAssertEqual(stats.passRatePercent, 50)
        XCTAssertEqual(stats.totalCostMicros, 80_000)
        XCTAssertEqual(stats.footerLabel, "30d: 2 runs · 50% passed · $0.08 total")
    }

    func testInspectorAddsRunsTabFirstAndDefaultsToRunsOnScheduledChats() {
        let failedSummary = makeSummary(id: "t-1", name: "Morning Brief", lastRunState: .failed, lastRunError: "Timeout")
        let schedSession = API.ChatSession(
            agent: API.AgentRef(colorIndex: 0, handle: "judy", id: "a1", name: "Judy"),
            archived: false,
            createdAt: "2026-12-01T08:00:00Z",
            harness: API.Harness(rawValue: "claude-code"),
            id: "chat-sched",
            messageCount: 4,
            model: "claude-sonnet",
            revision: 1,
            scheduledTask: failedSummary,
            state: .idle,
            title: "Morning Brief",
            unread: 0,
            updatedAt: "2026-12-01T08:01:00Z"
        )
        let model = ChatInspectorLogic.buildInspectorModel(ChatInspectorLogic.Input(
            chatId: "chat-sched",
            session: schedSession,
            open: true
        ))
        XCTAssertEqual(model.tabs.first?.id, ChatInspectorLogic.runsTabId)
        XCTAssertEqual(model.activeTabId, ChatInspectorLogic.runsTabId)
        XCTAssertEqual(model.tabs.first?.badge, NavBadge(text: "!", tone: .danger))
        XCTAssertNil(model.tabs.first?.busy)

        let runningSession = API.ChatSession(
            agent: API.AgentRef(colorIndex: 0, handle: "judy", id: "a1", name: "Judy"),
            archived: false,
            createdAt: "2026-12-01T08:00:00Z",
            harness: API.Harness(rawValue: "claude-code"),
            id: "chat-sched",
            messageCount: 4,
            model: "claude-sonnet",
            revision: 1,
            scheduledTask: makeSummary(id: "t-1", lastRunState: .running),
            state: .running,
            title: "Morning Brief",
            unread: 0,
            updatedAt: "2026-12-01T08:01:00Z"
        )
        let runningModel = ChatInspectorLogic.buildInspectorModel(ChatInspectorLogic.Input(
            chatId: "chat-sched",
            session: runningSession,
            open: true
        ))
        XCTAssertEqual(runningModel.tabs.first?.busy, true)
        XCTAssertNil(runningModel.tabs.first?.badge)
    }

    func testScheduleSlashCommandRegisteredAndParsed() {
        let cmd = ChatSlashCommand.named("schedule")
        XCTAssertNotNil(cmd)
        XCTAssertEqual(cmd?.optionalArg, true)
        XCTAssertEqual(ChatSlashCommandLogic.parseCommand("/schedule"), ChatParsedCommand(name: "schedule", arg: ""))
        XCTAssertEqual(
            ChatSlashCommandLogic.parseCommand("/schedule Daily PR review"),
            ChatParsedCommand(name: "schedule", arg: "Daily PR review")
        )
    }

    func testScheduledDraftRoundTripsSpaceChatAndContextFlagsAndNavShowsRunStates() {
        let task = API.ScheduledTask(
            atTime: "08:00",
            chatId: "chat-1",
            connectorIds: [],
            cron: "",
            enabled: true,
            frequency: .daily,
            freshChatPerRun: false,
            freshContextPerRun: true,
            id: "t-1",
            instructions: "Daily check",
            kind: .prompt,
            monthDay: 1,
            name: "Daily Brief",
            nextRunAt: "2026-12-02T08:00:00Z",
            personaId: "p-1",
            project: nil,
            revision: 3,
            runs: [
                API.ScheduledRun(
                    chatId: "chat-1",
                    costMicros: 20_000,
                    error: "Boom",
                    finishedAt: "2026-12-01T16:01:00Z",
                    freshContext: true,
                    href: "/chat/chat-1?message=m-1",
                    id: "r-1",
                    startedAt: "2026-12-01T16:00:00Z",
                    state: .failed,
                    summary: "",
                    trigger: .schedule,
                    triggerMessageId: "m-1"
                )
            ],
            spaceId: "sp-personal",
            timezone: "America/New_York",
            upcoming: [],
            weekdays: []
        )

        var draft = ScheduledLogic.TaskDraft.from(task)
        XCTAssertEqual(draft.spaceId, "sp-personal")
        XCTAssertEqual(draft.chatId, "chat-1")
        XCTAssertEqual(draft.freshChatPerRun, false)
        XCTAssertEqual(draft.freshContextPerRun, true)

        let persistentInput = draft.toInput()
        XCTAssertEqual(persistentInput.spaceId, "sp-personal")
        XCTAssertEqual(persistentInput.chatId, "chat-1")
        XCTAssertEqual(persistentInput.freshChatPerRun, false)
        XCTAssertEqual(persistentInput.freshContextPerRun, true)

        draft.freshChatPerRun = true
        let isolatedInput = draft.toInput()
        XCTAssertNil(isolatedInput.chatId)
        XCTAssertEqual(isolatedInput.freshChatPerRun, true)

        let nav = ScheduledLogic.navModel(
            tasks: [task],
            filter: .all,
            selectedId: task.id,
            now: Self.fixedNow,
            calendar: Self.utcCalendar
        )
        let item = nav.sections.first?.items.first
        XCTAssertEqual(item?.status, .danger)
        XCTAssertEqual(item?.badge, NavBadge(text: "!", tone: .danger))
        XCTAssertTrue(item?.subtitle?.contains("Ran 30m") == true)
        XCTAssertTrue(item?.subtitle?.contains("Daily 8:00 AM") == true)
    }

    func testSpacesNavModelMarksPersistentScheduledChatsWithClockAndCadence() {
        let space = API.ChatSpace(
            chatCount: 1,
            color: .blue,
            connectorIds: [],
            createdAt: "2026-11-01T00:00:00Z",
            description: "",
            id: "sp-1",
            inlineTokens: 0,
            instructions: "",
            memoryCount: 0,
            name: "Vesper",
            sourceCount: 0,
            spaceMemory: false,
            updatedAt: "2026-12-01T00:00:00Z"
        )
        let schedChat = API.ChatSession(
            agent: API.AgentRef(colorIndex: 0, handle: "judy", id: "a1", name: "Judy"),
            archived: false,
            createdAt: "2026-12-01T08:00:00Z",
            harness: API.Harness(rawValue: "claude-code"),
            id: "chat-sp-1",
            lastMessageAt: "2026-12-01T08:01:00Z",
            messageCount: 2,
            model: "claude-sonnet",
            revision: 1,
            scheduledTask: makeSummary(id: "t-sp", name: "Vesper Brief", atTime: "08:00"),
            state: .idle,
            title: "Vesper Brief",
            unread: 0,
            updatedAt: "2026-12-01T08:01:00Z"
        )
        let nav = SpacesLogic.navModel(
            spaces: [space],
            activeSpaceId: "sp-1",
            chats: [schedChat],
            viewedChatId: nil
        )
        let child = nav.sections.first?.items.first?.children?.first
        XCTAssertEqual(child?.icon, "clock")
        XCTAssertEqual(child?.subtitle, "Daily 8:00 AM")
    }
}
