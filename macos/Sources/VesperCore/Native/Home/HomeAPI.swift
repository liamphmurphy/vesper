import Foundation

/// Activity-adaptive lens on the native Vesper Home Screen (/home).
public enum HomeLens: String, Codable, Sendable, CaseIterable, Equatable, Hashable {
    case all
    case personal
    case engineering

    public var label: String {
        switch self {
        case .all: "All"
        case .personal: "Personal"
        case .engineering: "Engineering"
        }
    }
}

public struct HomeGreeting: Codable, Sendable, Equatable {
    public var dateKicker: String
    public var headline: String
    public var tail: String
    public var tailTone: String

    enum CodingKeys: String, CodingKey {
        case dateKicker = "date_kicker"
        case headline, tail
        case tailTone = "tail_tone"
    }

    public init(dateKicker: String = "", headline: String = "", tail: String = "", tailTone: String = "neutral") {
        self.dateKicker = dateKicker
        self.headline = headline
        self.tail = tail
        self.tailTone = tailTone
    }
}

public struct HomeFocusSummary: Codable, Sendable, Equatable {
    public var active: Bool
    public var name: String?

    public init(active: Bool = false, name: String? = nil) {
        self.active = active
        self.name = name
    }
}

public struct HomeCounts: Codable, Sendable, Equatable {
    public var approvals: Int
    public var mailFollowups: Int
    public var overdueReminders: Int
    public var todayReminders: Int
    public var knowledgeReviews: Int
    public var calendarProposals: Int
    public var activeRuns: Int
    public var pendingPushes: Int
    public var totalWaiting: Int

    enum CodingKeys: String, CodingKey {
        case approvals
        case mailFollowups = "mail_followups"
        case overdueReminders = "overdue_reminders"
        case todayReminders = "today_reminders"
        case knowledgeReviews = "knowledge_reviews"
        case calendarProposals = "calendar_proposals"
        case activeRuns = "active_runs"
        case pendingPushes = "pending_pushes"
        case totalWaiting = "total_waiting"
    }

    public init(
        approvals: Int = 0,
        mailFollowups: Int = 0,
        overdueReminders: Int = 0,
        todayReminders: Int = 0,
        knowledgeReviews: Int = 0,
        calendarProposals: Int = 0,
        activeRuns: Int = 0,
        pendingPushes: Int = 0,
        totalWaiting: Int = 0
    ) {
        self.approvals = approvals
        self.mailFollowups = mailFollowups
        self.overdueReminders = overdueReminders
        self.todayReminders = todayReminders
        self.knowledgeReviews = knowledgeReviews
        self.calendarProposals = calendarProposals
        self.activeRuns = activeRuns
        self.pendingPushes = pendingPushes
        self.totalWaiting = totalWaiting
    }
}

public struct HomeActiveRun: Codable, Sendable, Equatable, Identifiable {
    public var id: String { chatId }
    public var chatId: String
    public var title: String
    public var branch: String?
    public var repoUrl: String?
    public var personaName: String?
    public var harness: String?
    public var state: String
    public var stepIntoRunAvailable: Bool
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case chatId = "chat_id"
        case title, branch
        case repoUrl = "repo_url"
        case personaName = "persona_name"
        case harness, state
        case stepIntoRunAvailable = "step_into_run_available"
        case updatedAt = "updated_at"
    }

    public init(
        chatId: String,
        title: String,
        branch: String? = nil,
        repoUrl: String? = nil,
        personaName: String? = nil,
        harness: String? = nil,
        state: String = "running",
        stepIntoRunAvailable: Bool = false,
        updatedAt: String = ""
    ) {
        self.chatId = chatId
        self.title = title
        self.branch = branch
        self.repoUrl = repoUrl
        self.personaName = personaName
        self.harness = harness
        self.state = state
        self.stepIntoRunAvailable = stepIntoRunAvailable
        self.updatedAt = updatedAt
    }
}

public struct HomePendingPush: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var chatId: String
    public var chatTitle: String
    public var title: String
    public var branch: String
    public var draft: Bool
    public var prNumber: Int?
    public var prUrl: String?
    public var createdAt: String

    enum CodingKeys: String, CodingKey {
        case id
        case chatId = "chat_id"
        case chatTitle = "chat_title"
        case title, branch, draft
        case prNumber = "pr_number"
        case prUrl = "pr_url"
        case createdAt = "created_at"
    }

    public init(
        id: String,
        chatId: String,
        chatTitle: String,
        title: String,
        branch: String,
        draft: Bool = false,
        prNumber: Int? = nil,
        prUrl: String? = nil,
        createdAt: String = ""
    ) {
        self.id = id
        self.chatId = chatId
        self.chatTitle = chatTitle
        self.title = title
        self.branch = branch
        self.draft = draft
        self.prNumber = prNumber
        self.prUrl = prUrl
        self.createdAt = createdAt
    }
}

public struct HomeWaitingItem: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var kind: String
    public var category: String
    public var title: String
    public var subtitle: String
    public var tone: String
    public var href: String
    public var actionLabel: String?
    public var actionKind: String?
    public var targetId: String?

    enum CodingKeys: String, CodingKey {
        case id, kind, category, title, subtitle, tone, href
        case actionLabel = "action_label"
        case actionKind = "action_kind"
        case targetId = "target_id"
    }

    public init(
        id: String,
        kind: String,
        category: String = "general",
        title: String,
        subtitle: String = "",
        tone: String = "neutral",
        href: String = "/mission",
        actionLabel: String? = nil,
        actionKind: String? = nil,
        targetId: String? = nil
    ) {
        self.id = id
        self.kind = kind
        self.category = category
        self.title = title
        self.subtitle = subtitle
        self.tone = tone
        self.href = href
        self.actionLabel = actionLabel
        self.actionKind = actionKind
        self.targetId = targetId
    }
}

public struct HomeEventSummary: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var title: String
    public var startAt: String
    public var endAt: String
    public var allDay: Bool
    public var location: String?
    public var calendarName: String?
    public var calendarColor: String?
    public var isNext: Bool

    enum CodingKeys: String, CodingKey {
        case id, title
        case startAt = "start_at"
        case endAt = "end_at"
        case allDay = "all_day"
        case location
        case calendarName = "calendar_name"
        case calendarColor = "calendar_color"
        case isNext = "is_next"
    }

    public init(
        id: String,
        title: String,
        startAt: String,
        endAt: String,
        allDay: Bool = false,
        location: String? = nil,
        calendarName: String? = nil,
        calendarColor: String? = nil,
        isNext: Bool = false
    ) {
        self.id = id
        self.title = title
        self.startAt = startAt
        self.endAt = endAt
        self.allDay = allDay
        self.location = location
        self.calendarName = calendarName
        self.calendarColor = calendarColor
        self.isNext = isNext
    }
}

public struct HomeReminderSummary: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var title: String
    public var dueAt: String?
    public var overdue: Bool
    public var listName: String?
    public var priority: Int

    enum CodingKeys: String, CodingKey {
        case id, title
        case dueAt = "due_at"
        case overdue
        case listName = "list_name"
        case priority
    }

    public init(id: String, title: String, dueAt: String? = nil, overdue: Bool = false, listName: String? = nil, priority: Int = 0) {
        self.id = id
        self.title = title
        self.dueAt = dueAt
        self.overdue = overdue
        self.listName = listName
        self.priority = priority
    }
}

public struct HomeCardItem: Codable, Sendable, Equatable {
    public var label: String
    public var detail: String?
    public var done: Bool?
    public var tone: String?
    public var href: String?

    public init(label: String, detail: String? = nil, done: Bool? = nil, tone: String? = nil, href: String? = nil) {
        self.label = label
        self.detail = detail
        self.done = done
        self.tone = tone
        self.href = href
    }
}

public struct HomeCardAction: Codable, Sendable, Equatable {
    public var label: String
    public var href: String?
    public var kind: String?

    public init(label: String, href: String? = nil, kind: String? = nil) {
        self.label = label
        self.href = href
        self.kind = kind
    }
}

public struct HomeCardViewOption: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var label: String
    public var kind: String?
    public var title: String?
    public var subtitle: String?
    public var metricValue: String?
    public var metricDelta: String?
    public var items: [HomeCardItem]?
    public var sparkline: [Double]?
    public var accent: String?
    public var href: String?
    public var actions: [HomeCardAction]?

    enum CodingKeys: String, CodingKey {
        case id, label, kind, title, subtitle
        case metricValue = "metric_value"
        case metricDelta = "metric_delta"
        case items, sparkline, accent, href, actions
    }

    public init(
        id: String,
        label: String,
        kind: String? = nil,
        title: String? = nil,
        subtitle: String? = nil,
        metricValue: String? = nil,
        metricDelta: String? = nil,
        items: [HomeCardItem]? = nil,
        sparkline: [Double]? = nil,
        accent: String? = nil,
        href: String? = nil,
        actions: [HomeCardAction]? = nil
    ) {
        self.id = id
        self.label = label
        self.kind = kind
        self.title = title
        self.subtitle = subtitle
        self.metricValue = metricValue
        self.metricDelta = metricDelta
        self.items = items
        self.sparkline = sparkline
        self.accent = accent
        self.href = href
        self.actions = actions
    }
}

public struct HomeCard: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var source: String
    public var sourceId: String?
    public var sourceLabel: String
    public var sourceSlug: String?
    public var category: String
    public var kind: String
    public var title: String
    public var subtitle: String?
    public var metricValue: String?
    public var metricDelta: String?
    public var items: [HomeCardItem]?
    public var sparkline: [Double]?
    public var accent: String?
    public var href: String?
    public var actions: [HomeCardAction]?
    public var views: [HomeCardViewOption]?
    public var priority: Int
    public var dismissible: Bool
    public var expiresAt: String?
    public var createdAt: String?
    public var updatedAt: String?

    enum CodingKeys: String, CodingKey {
        case id, source
        case sourceId = "source_id"
        case sourceLabel = "source_label"
        case sourceSlug = "source_slug"
        case category, kind, title, subtitle
        case metricValue = "metric_value"
        case metricDelta = "metric_delta"
        case items, sparkline, accent, href, actions, views, priority, dismissible
        case expiresAt = "expires_at"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        source: String,
        sourceId: String? = nil,
        sourceLabel: String,
        sourceSlug: String? = nil,
        category: String = "general",
        kind: String = "metric",
        title: String,
        subtitle: String? = nil,
        metricValue: String? = nil,
        metricDelta: String? = nil,
        items: [HomeCardItem]? = nil,
        sparkline: [Double]? = nil,
        accent: String? = nil,
        href: String? = nil,
        actions: [HomeCardAction]? = nil,
        views: [HomeCardViewOption]? = nil,
        priority: Int = 50,
        dismissible: Bool = false,
        expiresAt: String? = nil,
        createdAt: String? = nil,
        updatedAt: String? = nil
    ) {
        self.id = id
        self.source = source
        self.sourceId = sourceId
        self.sourceLabel = sourceLabel
        self.sourceSlug = sourceSlug
        self.category = category
        self.kind = kind
        self.title = title
        self.subtitle = subtitle
        self.metricValue = metricValue
        self.metricDelta = metricDelta
        self.items = items
        self.sparkline = sparkline
        self.accent = accent
        self.href = href
        self.actions = actions
        self.views = views
        self.priority = priority
        self.dismissible = dismissible
        self.expiresAt = expiresAt
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }
}

public struct HomeRecentChat: Codable, Sendable, Equatable, Identifiable {
    public var id: String { chatId }
    public var chatId: String
    public var title: String
    public var personaName: String?
    public var repoLabel: String?
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case chatId = "chat_id"
        case title
        case personaName = "persona_name"
        case repoLabel = "repo_label"
        case updatedAt = "updated_at"
    }

    public init(chatId: String, title: String, personaName: String? = nil, repoLabel: String? = nil, updatedAt: String = "") {
        self.chatId = chatId
        self.title = title
        self.personaName = personaName
        self.repoLabel = repoLabel
        self.updatedAt = updatedAt
    }
}

public struct HomeAppSummary: Codable, Sendable, Equatable, Identifiable {
    public var id: String { slug }
    public var slug: String
    public var name: String
    public var category: String
    public var accent: String?
    public var href: String

    public init(slug: String, name: String, category: String = "general", accent: String? = nil, href: String) {
        self.slug = slug
        self.name = name
        self.category = category
        self.accent = accent
        self.href = href
    }
}

public struct HomeSummary: Codable, Sendable, Equatable {
    public var lens: String
    public var generatedAt: String
    public var greeting: HomeGreeting
    public var focus: HomeFocusSummary
    public var nextEvent: HomeEventSummary?
    public var counts: HomeCounts
    public var activeRuns: [HomeActiveRun]
    public var pendingPushes: [HomePendingPush]
    public var waitingItems: [HomeWaitingItem]
    public var todayEvents: [HomeEventSummary]
    public var todayReminders: [HomeReminderSummary]
    public var cards: [HomeCard]
    public var recentCodingChats: [HomeRecentChat]
    public var homeApps: [HomeAppSummary]

    enum CodingKeys: String, CodingKey {
        case lens
        case generatedAt = "generated_at"
        case greeting, focus
        case nextEvent = "next_event"
        case counts
        case activeRuns = "active_runs"
        case pendingPushes = "pending_pushes"
        case waitingItems = "waiting_items"
        case todayEvents = "today_events"
        case todayReminders = "today_reminders"
        case cards
        case recentCodingChats = "recent_coding_chats"
        case homeApps = "home_apps"
    }

    public init(
        lens: String = "all",
        generatedAt: String = "",
        greeting: HomeGreeting = HomeGreeting(),
        focus: HomeFocusSummary = HomeFocusSummary(),
        nextEvent: HomeEventSummary? = nil,
        counts: HomeCounts = HomeCounts(),
        activeRuns: [HomeActiveRun] = [],
        pendingPushes: [HomePendingPush] = [],
        waitingItems: [HomeWaitingItem] = [],
        todayEvents: [HomeEventSummary] = [],
        todayReminders: [HomeReminderSummary] = [],
        cards: [HomeCard] = [],
        recentCodingChats: [HomeRecentChat] = [],
        homeApps: [HomeAppSummary] = []
    ) {
        self.lens = lens
        self.generatedAt = generatedAt
        self.greeting = greeting
        self.focus = focus
        self.nextEvent = nextEvent
        self.counts = counts
        self.activeRuns = activeRuns
        self.pendingPushes = pendingPushes
        self.waitingItems = waitingItems
        self.todayEvents = todayEvents
        self.todayReminders = todayReminders
        self.cards = cards
        self.recentCodingChats = recentCodingChats
        self.homeApps = homeApps
    }
}

public struct HomeDismissResponse: Codable, Sendable, Equatable {
    public var dismissed: Bool
    public var id: String
}

public enum HomeAPI {
    public static func summary(lens: HomeLens = .all) -> APIRequest<HomeSummary> {
        APIRequest(
            method: "GET",
            template: "/home/summary",
            path: "/api/v1/home/summary",
            query: [URLQueryItem(name: "lens", value: lens.rawValue)],
            decode: .json
        )
    }

    public static func dismissCard(id: String) -> APIRequest<HomeDismissResponse> {
        let enc = id.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? id
        return APIRequest(
            method: "POST",
            template: "/home/cards/{id}/dismiss",
            path: "/api/v1/home/cards/\(enc)/dismiss",
            decode: .json
        )
    }
}
