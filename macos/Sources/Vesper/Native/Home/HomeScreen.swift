import AppKit
import SwiftUI
import VesperCore

/// Redirects legacy `/inbox` routes into Mission Control (`/mission`) now that
/// glanceable triage lives on Home (`/home`) and deep keyboard triage lives in Mission Control.
struct InboxConsolidatedRedirectView: View {
    @Environment(NativeScreenContext.self) private var context

    var body: some View {
        Color.clear
            .onAppear {
                context.navigate("/mission", replace: true)
            }
    }
}

/// Native `/home`: calm editorial daily cockpit with activity-adaptive lenses
/// (`All` · `Personal` · `Engineering`), inline omni-composer + animated persona strip,
/// ephemeral Right Now fleet card, a Mission Control glance (the one triage queue), Today agenda, and
/// 100% native SwiftUI Custom App & Persona MCP cards. Its sidebar is also where every
/// Custom App and tool lives: it replaced the old `/apps` hub.
struct HomeScreen: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @AppStorage(AppsHomeLogic.showSecondaryToolsDefaultsKey) private var showSecondaryTools = false
    @AppStorage(AppsHomeLogic.pinnedSecondaryToolsDefaultsKey) private var pinnedSecondaryToolsRaw = ""

    @State private var lens: HomeLens = {
        if let raw = UserDefaults.standard.string(forKey: HomeLogic.lensDefaultsKey),
           let saved = HomeLens(rawValue: raw) {
            return saved
        }
        return .all
    }()
    @State private var composerText = ""
    @State private var selectedPersonaId: String?
    @State private var selectedRepoUrl: String?
    @State private var sendingPrompt = false
    @State private var completingIds: Set<String> = []
    @State private var openingDesktopChatIds: Set<String> = []
    @State private var watched: [QueryKey] = []
    @State private var navSearch = ""
    @State private var showNewAppSheet = false
    @State private var deleteTarget: API.CustomAppSummary?

    private static let personasRequest = API.listPersonas()
    private static let spacesRequest = API.listChatSpaces()
    private static let repositoriesRequest = API.searchRepositories()
    private static let appsRequest = API.listCustomApps()

    private var summaryRequest: APIRequest<HomeSummary> {
        HomeAPI.summary(lens: lens)
    }

    var body: some View {
        let p = theme.palette
        let store = context.store
        let summaryEntry = store.entry(summaryRequest)
        let summary = summaryEntry.data ?? {
            var empty = HomeSummary()
            empty.lens = lens.rawValue
            return empty
        }()
        let personas = store.entry(Self.personasRequest).data?.personas ?? []
        let spaces = store.entry(Self.spacesRequest).data?.spaces ?? []
        let repositories = store.entry(Self.repositoriesRequest).data ?? []
        let activePersona = resolvedPersona(personas: personas, defaultId: store.entry(Self.personasRequest).data?.defaultPersonaId)
        let currentChrome = buildChrome(summary: summaryEntry.data, spaces: spaces)
        let findEntries = buildFindEntries(summary: summary)
        let findTexts = findEntries.map(\.text)

        ZStack(alignment: .top) {
            ambientHalo(p: p)
                .ignoresSafeArea(edges: .top)

            ScrollViewReader { proxy in
                ScrollView {
                    VStack(alignment: .leading, spacing: 20) {
                        topBar(summary: summary, p: p)
                        greetingHeader(summary: summary, p: p)
                        omniComposer(
                            personas: personas,
                            activePersona: activePersona,
                            repositories: repositories,
                            p: p
                        )

                        if lens == .personal {
                            personalTimelineHero(summary: summary, p: p)
                        } else if HomeLogic.showsEngineeringHero(summary: summary, lens: lens) {
                            engineeringHero(summary: summary, p: p)
                        }

                        lowerFeedGrid(summary: summary, p: p)
                    }
                    .padding(.horizontal, 36)
                    .padding(.top, 20)
                    .padding(.bottom, 36)
                    .frame(maxWidth: 1080, alignment: .leading)
                    .frame(maxWidth: .infinity)
                }
                .onChange(of: context.find.current) { _, idx in
                    guard let idx, idx < findEntries.count else { return }
                    withAnimation(.easeOut(duration: 0.16)) {
                        proxy.scrollTo(findEntries[idx].id, anchor: .center)
                    }
                }
            }
        }
        .background(p.background)
        .task(id: lens) {
            UserDefaults.standard.set(lens.rawValue, forKey: HomeLogic.lensDefaultsKey)
            watch()
        }
        .onChange(of: findTexts, initial: true) { _, next in
            context.find.texts = next
        }
        .onChange(of: currentChrome, initial: true) { _, next in
            context.chrome = next
        }
        .onAppear {
            watch()
            context.chrome = currentChrome
            context.onCommand = { handleCommand($0) }
        }
        .onDisappear {
            context.onCommand = nil
            context.find.texts = []
            for key in watched { context.store.stopObserving(key) }
            watched = []
        }
        .sheet(isPresented: $showNewAppSheet) {
            NewCustomAppSheet(initialTemplate: .blank) { created in
                showNewAppSheet = false
                context.navigate("/apps/\(created.slug)")
            }
            .environment(context)
            .environment(\.vesperTheme, theme)
        }
        .alert(
            "Delete \(deleteTarget?.name ?? "app")?",
            isPresented: Binding(
                get: { deleteTarget != nil },
                set: { if !$0 { deleteTarget = nil } }
            )
        ) {
            Button("Cancel", role: .cancel) { deleteTarget = nil }
            Button("Delete", role: .destructive) {
                if let target = deleteTarget { deleteApp(target) }
            }
        } message: {
            Text("This permanently deletes the app, its version history, and its embedded SQLite database.")
        }
    }

    private func buildFindEntries(summary: HomeSummary) -> [(id: String, text: String)] {
        var entries: [(id: String, text: String)] = []
        if lens != .personal, HomeLogic.showsEngineeringHero(summary: summary, lens: lens) {
            for run in summary.activeRuns.prefix(3) {
                let text = [run.branch ?? "", run.title, run.personaName ?? "", run.harness ?? ""].joined(separator: " ")
                entries.append(("home:run:\(run.id)", text))
            }
        }
        if lens == .personal {
            for ev in summary.todayEvents.prefix(4) {
                entries.append(("home:ev:\(ev.id)", [ev.title, ev.location ?? ""].joined(separator: " ")))
            }
            for rem in summary.todayReminders.prefix(3) {
                entries.append(("home:rem:\(rem.id)", rem.title))
            }
        }
        for item in summary.waitingItems.prefix(5) {
            entries.append(("home:wait:\(item.id)", [item.title, item.subtitle].joined(separator: " ")))
        }
        if lens == .all {
            for ev in summary.todayEvents.prefix(4) {
                entries.append(("home:ev:\(ev.id)", [ev.title, ev.location ?? ""].joined(separator: " ")))
            }
        }
        for card in summary.cards {
            entries.append(("home:card:\(card.id)", [card.title, card.subtitle ?? "", card.sourceLabel].joined(separator: " ")))
        }
        if lens == .engineering {
            for chat in summary.recentCodingChats.prefix(5) {
                entries.append(("home:chat:\(chat.id)", [chat.title, chat.personaName ?? "", chat.repoLabel ?? ""].joined(separator: " ")))
            }
        }
        return entries
    }

    // MARK: - Ambient Halo & Top Bar

    private func ambientHalo(p: NativePalette) -> some View {
        let primary: Color = switch lens {
        case .all: p.accent
        case .personal: Color(.sRGB, red: 0.30, green: 0.79, blue: 0.75, opacity: 1)
        case .engineering: Color(.sRGB, red: 0.31, green: 0.65, blue: 0.99, opacity: 1)
        }
        return RadialGradient(
            colors: [primary.opacity(0.14), primary.opacity(0.03), Color.clear],
            center: UnitPoint(x: 0.45, y: 0.0),
            startRadius: 20,
            endRadius: 360
        )
        .frame(height: 280)
        .allowsHitTesting(false)
    }

    private func topBar(summary: HomeSummary, p: NativePalette) -> some View {
        HStack(spacing: 10) {
            Text(summary.greeting.dateKicker.isEmpty
                 ? Date().formatted(.dateTime.weekday(.wide).day().month(.wide).hour().minute()).uppercased()
                 : summary.greeting.dateKicker)
                .font(.system(size: 11, weight: .semibold, design: .monospaced))
                .foregroundStyle(p.tertiaryText)
                .lineLimit(1)

            Spacer(minLength: 12)

            if lens == .engineering, let nextChip = HomeLogic.nextEventChip(summary: summary) {
                Button {
                    context.navigate("/settings?section=calendar")
                } label: {
                    HStack(spacing: 5) {
                        Circle()
                            .fill(Color(.sRGB, red: 0.31, green: 0.65, blue: 0.99, opacity: 1))
                            .frame(width: 6, height: 6)
                        Text(nextChip)
                            .lineLimit(1)
                    }
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(p.text)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(p.surface, in: Capsule())
                    .overlay(Capsule().stroke(Color(.sRGB, red: 0.31, green: 0.65, blue: 0.99, opacity: 0.45), lineWidth: 1))
                }
                .buttonStyle(.plain)
            } else if lens == .personal, summary.focus.active {
                let focusLabel = (summary.focus.name ?? "").isEmpty ? "Personal Focus" : (summary.focus.name ?? "Personal Focus")
                HStack(spacing: 5) {
                    Circle()
                        .fill(Color(.sRGB, red: 0.30, green: 0.79, blue: 0.75, opacity: 1))
                        .frame(width: 6, height: 6)
                    Text(focusLabel)
                }
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(p.text)
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(p.surface, in: Capsule())
                .overlay(Capsule().stroke(Color(.sRGB, red: 0.30, green: 0.79, blue: 0.75, opacity: 0.45), lineWidth: 1))
            }

            // All · Personal · Engineering segmented lens pill
            HStack(spacing: 2) {
                ForEach(HomeLens.allCases, id: \.self) { option in
                    let active = lens == option
                    Button {
                        withAnimation(.easeOut(duration: 0.16)) {
                            lens = option
                        }
                    } label: {
                        Text(option.label)
                            .font(.system(size: 11.5, weight: active ? .semibold : .medium))
                            .foregroundStyle(active ? p.text : p.secondaryText)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 5)
                            .background(active ? p.selected : Color.clear, in: Capsule())
                            .overlay(
                                Capsule().stroke(active ? p.accent.opacity(0.55) : Color.clear, lineWidth: 1)
                            )
                            .contentShape(Capsule())
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(2)
            .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: Capsule())
            .overlay(Capsule().stroke(p.border, lineWidth: 1))
        }
    }

    // MARK: - Editorial Greeting

    private func greetingHeader(summary: HomeSummary, p: NativePalette) -> some View {
        let headline = summary.greeting.headline.isEmpty ? "Welcome back." : summary.greeting.headline
        let tail = summary.greeting.tail
        let tailColor: Color = switch summary.greeting.tailTone {
        case "warning": theme.swiftUIColor("state-waiting", fallback: .orange)
        case "accent": p.accent
        default: p.secondaryText
        }

        return VStack(alignment: .leading, spacing: 2) {
            Text(headline)
                .font(.system(size: 29, weight: .bold))
                .foregroundStyle(p.text)
                .fixedSize(horizontal: false, vertical: true)
            if !tail.isEmpty {
                Text(tail)
                    .font(.system(size: 27, weight: .semibold))
                    .foregroundStyle(tailColor)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    // MARK: - Omni-Composer & Animated Persona Strip

    private func omniComposer(
        personas: [API.Persona],
        activePersona: API.Persona?,
        repositories: [API.RepositoryEntry],
        p: NativePalette
    ) -> some View {
        let placeholder: String = {
            let name = activePersona?.name ?? "Vesper"
            switch lens {
            case .personal:
                return "Ask \(name), capture a note, or plan your day…"
            case .engineering:
                return "Assign a coding task to \(name), review a PR, or start a branch…"
            case .all:
                return "Ask \(name) anything, capture a note, or kick off a run…"
            }
        }()

        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                if let persona = activePersona {
                    WorkPersonaAvatarView(
                        id: persona.id,
                        handle: nil,
                        name: persona.name,
                        size: 26,
                        state: sendingPrompt ? .working : .idle,
                        active: true,
                        preferCharacter: true
                    )
                }

                TextField(placeholder, text: $composerText)
                    .textFieldStyle(.plain)
                    .font(.system(size: 13.5))
                    .foregroundStyle(p.text)
                    .disabled(sendingPrompt)
                    .onSubmit {
                        submitPrompt(activePersona: activePersona)
                    }

                if lens == .engineering, !repositories.isEmpty {
                    Menu {
                        Button("No repository") { selectedRepoUrl = nil }
                        Divider()
                        ForEach(repositories.prefix(12), id: \.url) { repo in
                            Button(repo.name) { selectedRepoUrl = repo.url }
                        }
                    } label: {
                        HStack(spacing: 5) {
                            Circle().fill(p.accent).frame(width: 6, height: 6)
                            Text(selectedRepoUrl.flatMap { url in
                                repositories.first(where: { $0.url == url })?.name
                            } ?? "Repository")
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(p.secondaryText)
                                .lineLimit(1)
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(theme.swiftUIColor("surface-raised", fallback: p.hover), in: Capsule())
                        .overlay(Capsule().stroke(p.border, lineWidth: 1))
                    }
                    .menuStyle(.borderlessButton)
                    .fixedSize()
                }

                Button {
                    submitPrompt(activePersona: activePersona)
                } label: {
                    ZStack {
                        Circle()
                            .fill(composerText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? p.border : p.accent)
                            .frame(width: 30, height: 30)
                        if sendingPrompt {
                            ProgressView().controlSize(.mini)
                        } else {
                            Image(systemName: "arrow.up")
                                .font(.system(size: 12, weight: .bold))
                                .foregroundStyle(p.background)
                        }
                    }
                }
                .buttonStyle(.plain)
                .disabled(sendingPrompt || composerText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 9)
            .background(p.surface, in: Capsule())
            .overlay(Capsule().stroke(p.border, lineWidth: 1.2))

            if !personas.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        ForEach(personas.prefix(8), id: \.id) { persona in
                            let isSelected = activePersona?.id == persona.id
                            Button {
                                selectedPersonaId = persona.id
                            } label: {
                                HStack(spacing: 6) {
                                    WorkPersonaAvatarView(
                                        id: persona.id,
                                        handle: nil,
                                        name: persona.name,
                                        size: 18,
                                        state: .idle,
                                        active: isSelected,
                                        preferCharacter: true
                                    )
                                    Text(persona.name)
                                        .font(.system(size: 12, weight: isSelected ? .semibold : .medium))
                                        .foregroundStyle(isSelected ? p.text : p.secondaryText)
                                        .lineLimit(1)
                                }
                                .padding(.horizontal, 10)
                                .padding(.vertical, 5)
                                .background(isSelected ? p.selected : p.surface, in: Capsule())
                                .overlay(
                                    Capsule().stroke(isSelected ? p.accent.opacity(0.7) : p.border, lineWidth: isSelected ? 1.2 : 1)
                                )
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
            }
        }
    }

    // MARK: - Situational Hero Cards

    private func engineeringHero(summary: HomeSummary, p: NativePalette) -> some View {
        let accentBorder: Color = lens == .engineering
            ? Color(.sRGB, red: 0.31, green: 0.65, blue: 0.99, opacity: 0.38)
            : p.accent.opacity(0.35)
        let green = theme.swiftUIColor("state-done", fallback: .green)
        let amber = theme.swiftUIColor("state-waiting", fallback: .orange)

        return VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Circle()
                    .fill(summary.activeRuns.isEmpty ? p.tertiaryText : green)
                    .frame(width: 7, height: 7)
                Text(lens == .engineering
                     ? "ACTIVE FLEET & PR GATES · PINNED IN ENGINEERING LENS"
                     : "RIGHT NOW · ACTIVE IN VESPER")
                    .font(.system(size: 10.5, weight: .bold, design: .monospaced))
                    .foregroundStyle(lens == .engineering ? Color(.sRGB, red: 0.31, green: 0.65, blue: 0.99, opacity: 1) : p.secondaryText)
                Spacer()
                if lens == .all {
                    Text("Auto-hides when idle")
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(p.tertiaryText)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 3)
                        .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: Capsule())
                        .overlay(Capsule().stroke(p.border, lineWidth: 1))
                }
            }

            Divider().overlay(p.border)

            if summary.activeRuns.isEmpty && summary.pendingPushes.isEmpty {
                HStack(spacing: 10) {
                    Image(systemName: "checkmark.seal")
                        .foregroundStyle(green)
                    Text("No coding runs in flight and no pending PR pushes. Start a branch above or open PR Workbench.")
                        .font(.system(size: 12.5))
                        .foregroundStyle(p.secondaryText)
                    Spacer()
                    Button("PR Workbench") { context.navigate("/prs") }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                }
                .padding(.vertical, 6)
            } else {
                VStack(spacing: 8) {
                    ForEach(summary.activeRuns.prefix(3)) { run in
                        HStack(spacing: 10) {
                            Circle().fill(green).frame(width: 7, height: 7)
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: 8) {
                                    Text((run.branch ?? "").isEmpty ? run.title : (run.branch ?? run.title))
                                        .font(.system(size: 12.5, weight: .semibold, design: .monospaced))
                                        .foregroundStyle(p.text)
                                        .lineLimit(1)
                                    if let persona = run.personaName, !persona.isEmpty {
                                        Text(persona)
                                            .font(.system(size: 10, weight: .medium))
                                            .foregroundStyle(p.secondaryText)
                                            .padding(.horizontal, 7)
                                            .padding(.vertical, 2)
                                            .background(theme.swiftUIColor("surface-raised", fallback: p.hover), in: Capsule())
                                    }
                                    if let harness = run.harness, !harness.isEmpty {
                                        Text(harness)
                                            .font(.system(size: 10, design: .monospaced))
                                            .foregroundStyle(p.tertiaryText)
                                            .padding(.horizontal, 7)
                                            .padding(.vertical, 2)
                                            .background(p.surface, in: Capsule())
                                            .overlay(Capsule().stroke(p.border, lineWidth: 1))
                                    }
                                }
                                Text(run.title)
                                    .font(.system(size: 11.5))
                                    .foregroundStyle(p.secondaryText)
                                    .lineLimit(1)
                            }
                            Spacer(minLength: 8)
                            if !(run.repoUrl ?? "").isEmpty {
                                Button {
                                    openRunInDesktop(run)
                                } label: {
                                    HStack(spacing: 5) {
                                        Image(systemName: "desktopcomputer")
                                            .imageScale(.small)
                                        Text("Open in Desktop")
                                            .lineLimit(1)
                                    }
                                    .font(.system(size: 11, weight: .semibold))
                                    .foregroundStyle(p.accent)
                                    .padding(.horizontal, 10)
                                    .padding(.vertical, 5)
                                    .background(p.accent.opacity(0.16), in: Capsule())
                                    .overlay(Capsule().stroke(p.accent.opacity(0.5), lineWidth: 1))
                                    .contentShape(Capsule())
                                }
                                .buttonStyle(.plain)
                                .disabled(openingDesktopChatIds.contains(run.chatId))
                                .help("Open this chat\u{2019}s repository branch in a Desktop VM")
                            }
                            Button("Live Workbench") {
                                context.navigate("/chat/\(run.chatId)?panel=turn")
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                        }
                        .padding(10)
                        .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 10))
                        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border, lineWidth: 1))
                        .id("home:run:\(run.id)")
                    }

                    ForEach(summary.pendingPushes.prefix(2)) { push in
                        HStack(spacing: 10) {
                            Circle().fill(amber).frame(width: 7, height: 7)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(push.title)
                                    .font(.system(size: 12.5, weight: .semibold))
                                    .foregroundStyle(p.text)
                                    .lineLimit(1)
                                Text("Push approval · \(push.branch) · \(push.chatTitle)")
                                    .font(.system(size: 11))
                                    .foregroundStyle(p.secondaryText)
                                    .lineLimit(1)
                            }
                            Spacer(minLength: 8)
                            Button("Review Push") {
                                context.navigate("/chat/\(push.chatId)")
                            }
                            .buttonStyle(.borderedProminent)
                            .controlSize(.small)
                        }
                        .padding(10)
                        .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 10))
                        .overlay(RoundedRectangle(cornerRadius: 10).stroke(amber.opacity(0.35), lineWidth: 1))
                    }
                }
            }
        }
        .padding(16)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).stroke(accentBorder, lineWidth: 1))
    }

    private func personalTimelineHero(summary: HomeSummary, p: NativePalette) -> some View {
        let teal = Color(.sRGB, red: 0.30, green: 0.79, blue: 0.75, opacity: 1)
        return VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("TODAY'S FLOW · SCHEDULE & REMINDERS")
                    .font(.system(size: 10.5, weight: .bold, design: .monospaced))
                    .foregroundStyle(teal)
                Spacer()
                Button("Calendar Settings →") { context.navigate("/settings?section=calendar") }
                    .buttonStyle(.plain)
                    .font(.system(size: 11))
                    .foregroundStyle(p.secondaryText)
            }

            if summary.todayEvents.isEmpty && summary.todayReminders.isEmpty {
                Text("Clear schedule ahead — nothing on your calendar or reminders list for today.")
                    .font(.system(size: 12.5))
                    .foregroundStyle(p.secondaryText)
                    .padding(.vertical, 6)
            } else {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(alignment: .top, spacing: 14) {
                        ForEach(summary.todayEvents.prefix(4)) { ev in
                            VStack(alignment: .leading, spacing: 4) {
                                HStack(spacing: 6) {
                                    Circle()
                                        .fill(ev.isNext ? teal : p.accent)
                                        .frame(width: 8, height: 8)
                                    Text(ev.allDay ? "ALL DAY" : HomeLogic.shortTime(ev.startAt))
                                        .font(.system(size: 11.5, weight: .bold, design: .monospaced))
                                        .foregroundStyle(ev.isNext ? teal : p.secondaryText)
                                }
                                Text(ev.title)
                                    .font(.system(size: 13, weight: .semibold))
                                    .foregroundStyle(p.text)
                                    .lineLimit(2)
                                if let loc = ev.location, !loc.isEmpty {
                                    Text(loc)
                                        .font(.system(size: 11))
                                        .foregroundStyle(p.tertiaryText)
                                        .lineLimit(1)
                                }
                            }
                            .padding(12)
                            .frame(width: 215, alignment: .leading)
                            .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 10))
                            .overlay(RoundedRectangle(cornerRadius: 10).stroke(ev.isNext ? teal.opacity(0.45) : p.border, lineWidth: 1))
                            .id("home:ev:\(ev.id)")
                        }

                        ForEach(summary.todayReminders.prefix(3)) { rem in
                            VStack(alignment: .leading, spacing: 4) {
                                HStack(spacing: 6) {
                                    Circle()
                                        .fill(rem.overdue ? theme.swiftUIColor("pill-blocked-fg", fallback: .red) : theme.swiftUIColor("state-waiting", fallback: .orange))
                                        .frame(width: 8, height: 8)
                                    Text(rem.overdue ? "OVERDUE" : "REMINDER")
                                        .font(.system(size: 10, weight: .bold, design: .monospaced))
                                        .foregroundStyle(rem.overdue ? theme.swiftUIColor("pill-blocked-fg", fallback: .red) : theme.swiftUIColor("state-waiting", fallback: .orange))
                                }
                                Text(rem.title)
                                    .font(.system(size: 13, weight: .semibold))
                                    .foregroundStyle(p.text)
                                    .lineLimit(2)
                                Button("Mark done") { completeReminder(id: rem.id) }
                                    .buttonStyle(.bordered)
                                    .controlSize(.mini)
                                    .disabled(completingIds.contains(rem.id))
                            }
                            .padding(12)
                            .frame(width: 215, alignment: .leading)
                            .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 10))
                            .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border, lineWidth: 1))
                            .id("home:rem:\(rem.id)")
                        }
                    }
                }
            }
        }
        .padding(16)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).stroke(teal.opacity(0.32), lineWidth: 1))
    }

    // MARK: - Lower Two-Column Feed

    private func lowerFeedGrid(summary: HomeSummary, p: NativePalette) -> some View {
        HStack(alignment: .top, spacing: 18) {
            VStack(spacing: 16) {
                waitingForYouCard(summary: summary, p: p)
                if lens == .all {
                    todayAgendaCard(summary: summary, p: p)
                }
            }
            .frame(maxWidth: .infinity)

            VStack(spacing: 16) {
                forYouFeedCard(summary: summary, p: p)
                if lens == .engineering, !summary.recentCodingChats.isEmpty {
                    recentCodingThreadsCard(summary.recentCodingChats, p: p)
                }
            }
            .frame(maxWidth: .infinity)
        }
    }

    private func waitingForYouCard(summary: HomeSummary, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text(lens == .engineering ? "Engineering queue" : "Waiting for you")
                    .font(.system(size: 14.5, weight: .bold))
                    .foregroundStyle(p.text)
                Spacer()
                Button(lens == .engineering ? "PR Workbench →" : "Mission Control (⌘0) →") {
                    context.navigate(lens == .engineering ? "/prs" : "/mission")
                }
                .buttonStyle(.plain)
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(p.accent)
            }

            missionGlance(counts: summary.counts, p: p)

            if summary.waitingItems.isEmpty {
                HStack(spacing: 8) {
                    Image(systemName: "checkmark.circle")
                        .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                    Text("You’re all caught up.")
                        .font(.system(size: 12.5))
                        .foregroundStyle(p.secondaryText)
                }
                .padding(.vertical, 8)
            } else {
                VStack(spacing: 0) {
                    ForEach(Array(summary.waitingItems.prefix(5).enumerated()), id: \.element.id) { idx, item in
                        if idx > 0 { Divider().overlay(p.border) }
                        HStack(spacing: 10) {
                            Circle()
                                .fill(toneColor(item.tone, p: p))
                                .frame(width: 7, height: 7)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(item.title)
                                    .font(.system(size: 12.5, weight: .medium))
                                    .foregroundStyle(p.text)
                                    .lineLimit(1)
                                if !item.subtitle.isEmpty {
                                    Text(item.subtitle)
                                        .font(.system(size: 10.5))
                                        .foregroundStyle(p.tertiaryText)
                                        .lineLimit(1)
                                }
                            }
                            Spacer(minLength: 6)
                            Button(item.actionLabel ?? "Open") {
                                if item.actionKind == "complete_reminder", let tid = item.targetId {
                                    completeReminder(id: tid)
                                } else {
                                    context.navigate(item.href)
                                }
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                            .disabled(item.targetId.map { completingIds.contains($0) } ?? false)
                        }
                        .padding(.vertical, 9)
                        .id("home:wait:\(item.id)")
                    }
                }
            }
        }
        .padding(16)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).stroke(p.border, lineWidth: 1))
    }

    /// One line on Mission Control's queue; clicking it opens `/mission`.
    private func missionGlance(counts: HomeCounts, p: NativePalette) -> some View {
        let glance = HomeLogic.queueGlance(counts: counts)
        let tint = glance.isClear ? theme.swiftUIColor("state-done", fallback: .green) : p.accent
        return Button {
            context.navigate("/mission")
        } label: {
            HStack(spacing: 10) {
                Image(systemName: glance.isClear ? "checkmark.circle" : "tray.full")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(tint)
                    .frame(width: 28, height: 28)
                    .background(tint.opacity(0.14), in: Circle())
                VStack(alignment: .leading, spacing: 1) {
                    Text(glance.title)
                        .font(.system(size: 15, weight: .bold))
                        .foregroundStyle(p.text)
                    Text(glance.detail)
                        .font(.system(size: 11.5))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                }
                Spacer(minLength: 6)
                Image(systemName: "chevron.right")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .background(theme.swiftUIColor("surface-raised", fallback: p.hover), in: RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border, lineWidth: 1))
            .contentShape(RoundedRectangle(cornerRadius: 10))
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(glance.title). \(glance.detail)")
        .accessibilityHint("Opens Mission Control")
    }

    private func todayAgendaCard(summary: HomeSummary, p: NativePalette) -> some View {
        let blue = Color(.sRGB, red: 0.31, green: 0.65, blue: 0.99, opacity: 1)
        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Today")
                    .font(.system(size: 14.5, weight: .bold))
                    .foregroundStyle(p.text)
                Text("\(summary.todayEvents.count) events · \(summary.counts.overdueReminders + summary.counts.todayReminders) reminders")
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.tertiaryText)
                Spacer()
                Button("Calendar Settings →") { context.navigate("/settings?section=calendar") }
                    .buttonStyle(.plain)
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.secondaryText)
            }

            if summary.todayEvents.isEmpty {
                Text("No calendar events remaining today.")
                    .font(.system(size: 12.5))
                    .foregroundStyle(p.secondaryText)
                    .padding(.vertical, 6)
            } else {
                VStack(spacing: 6) {
                    ForEach(summary.todayEvents.prefix(4)) { ev in
                        HStack(spacing: 10) {
                            RoundedRectangle(cornerRadius: 1.5)
                                .fill(ev.isNext ? blue : p.accent)
                                .frame(width: 3, height: 24)
                            Text(ev.allDay ? "ALL DAY" : HomeLogic.shortTime(ev.startAt))
                                .font(.system(size: 12, weight: .semibold, design: .monospaced))
                                .foregroundStyle(ev.isNext ? p.text : p.secondaryText)
                                .frame(width: 52, alignment: .leading)
                            VStack(alignment: .leading, spacing: 1) {
                                Text(ev.title)
                                    .font(.system(size: 12.5, weight: ev.isNext ? .semibold : .medium))
                                    .foregroundStyle(p.text)
                                    .lineLimit(1)
                                if let loc = ev.location, !loc.isEmpty {
                                    Text(loc)
                                        .font(.system(size: 10.5))
                                        .foregroundStyle(ev.isNext ? blue : p.tertiaryText)
                                        .lineLimit(1)
                                }
                            }
                            Spacer()
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 7)
                        .background(ev.isNext ? blue.opacity(0.10) : Color.clear, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(ev.isNext ? blue.opacity(0.35) : Color.clear, lineWidth: 1))
                        .id("home:ev:\(ev.id)")
                    }
                }
            }
        }
        .padding(16)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).stroke(p.border, lineWidth: 1))
    }

    private func forYouFeedCard(summary: HomeSummary, p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Text("For you")
                    .font(.system(size: 14.5, weight: .bold))
                    .foregroundStyle(p.text)
                Spacer()
                if !summary.homeApps.isEmpty {
                    Text("From apps marked \(HomeLogic.homeFeedMarker) in the sidebar")
                        .font(.system(size: 11))
                        .foregroundStyle(p.tertiaryText)
                }
            }

            if summary.cards.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    Text("No cards in this lens yet.")
                        .font(.system(size: 12.5, weight: .medium))
                        .foregroundStyle(p.secondaryText)
                    Text("Enable manifest.home_feed on any Custom App (read-only SQLite → native SwiftUI card) or ask a persona to post_home_card.")
                        .font(.system(size: 11.5))
                        .foregroundStyle(p.tertiaryText)
                }
                .padding(12)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border, lineWidth: 1))
            } else {
                VStack(spacing: 10) {
                    ForEach(summary.cards) { card in
                        HomeCardView(
                            card: card,
                            onNavigate: { href in context.navigate(href) },
                            onDismiss: card.dismissible ? { id in dismissCard(id: id) } : nil
                        )
                        .id("home:card:\(card.id)")
                    }
                }
            }
        }
        .padding(16)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).stroke(p.border, lineWidth: 1))
    }

    private func recentCodingThreadsCard(_ chats: [HomeRecentChat], p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("RECENT CODING THREADS")
                .font(.system(size: 10, weight: .bold, design: .monospaced))
                .foregroundStyle(p.tertiaryText)

            VStack(spacing: 0) {
                ForEach(Array(chats.prefix(5).enumerated()), id: \.element.id) { idx, chat in
                    if idx > 0 { Divider().overlay(p.border) }
                    Button {
                        context.navigate("/chat/\(chat.chatId)")
                    } label: {
                        HStack(spacing: 8) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(chat.title)
                                    .font(.system(size: 12.5, weight: .medium))
                                    .foregroundStyle(p.text)
                                    .lineLimit(1)
                                if let persona = chat.personaName, !persona.isEmpty {
                                    Text(persona)
                                        .font(.system(size: 10.5))
                                        .foregroundStyle(p.tertiaryText)
                                }
                            }
                            Spacer()
                            if let repo = chat.repoLabel, !repo.isEmpty {
                                Text(repo)
                                    .font(.system(size: 10, design: .monospaced))
                                    .foregroundStyle(p.secondaryText)
                                    .padding(.horizontal, 7)
                                    .padding(.vertical, 3)
                                    .background(p.surface, in: RoundedRectangle(cornerRadius: 5))
                                    .overlay(RoundedRectangle(cornerRadius: 5).stroke(p.border, lineWidth: 1))
                            }
                        }
                        .padding(.vertical, 8)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .id("home:chat:\(chat.id)")
                }
            }
        }
        .padding(16)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).stroke(p.border, lineWidth: 1))
    }

    // MARK: - Actions & Helpers

    private func resolvedPersona(personas: [API.Persona], defaultId: String?) -> API.Persona? {
        if let selectedPersonaId, let found = personas.first(where: { $0.id == selectedPersonaId }) {
            return found
        }
        if let defaultId, let found = personas.first(where: { $0.id == defaultId }) {
            return found
        }
        return personas.first
    }

    private func submitPrompt(activePersona: API.Persona?) {
        let trimmed = composerText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, !sendingPrompt else { return }
        sendingPrompt = true
        Task {
            defer { sendingPrompt = false }
            do {
                let created = try await context.store.mutate(
                    API.createChat(body: API.NewChat(
                        message: API.NewChatMessage(body: trimmed),
                        personaId: activePersona?.id,
                        repoUrl: lens == .engineering ? selectedRepoUrl : nil
                    )),
                    invalidating: QueryInvalidation(resources: ["chats", "home"])
                )
                composerText = ""
                context.navigate("/chat/\(created.id)")
            } catch {
                let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                context.showToast(ToastItemModel(id: "home.compose", title: msg, tone: .error))
            }
        }
    }

    private func openRunInDesktop(_ run: HomeActiveRun) {
        guard !openingDesktopChatIds.contains(run.chatId) else { return }
        openingDesktopChatIds.insert(run.chatId)
        Task {
            defer { openingDesktopChatIds.remove(run.chatId) }
            await ChatScreen.performOpenBranchInDesktop(
                context: context,
                chatId: run.chatId,
                repoUrl: run.repoUrl,
                branch: run.branch,
                navigateToChatFirst: true
            )
        }
    }

    private func completeReminder(id: String) {
        guard !completingIds.contains(id) else { return }
        completingIds.insert(id)
        Task {
            defer { completingIds.remove(id) }
            do {
                _ = try await context.store.mutate(
                    CalendarAPI.updateReminder(id: id, completed: true),
                    invalidating: QueryInvalidation(resources: ["calendar", "home"])
                )
                _ = await context.store.refetch(summaryRequest)
            } catch {
                let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                context.showToast(ToastItemModel(id: "home.reminder", title: msg, tone: .error))
            }
        }
    }

    private func dismissCard(id: String) {
        Task {
            do {
                _ = try await context.store.mutate(
                    HomeAPI.dismissCard(id: id),
                    invalidating: QueryInvalidation(resources: ["home"])
                )
                _ = await context.store.refetch(summaryRequest)
            } catch {
                let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                context.showToast(ToastItemModel(id: "home.dismiss", title: msg, tone: .error))
            }
        }
    }

    private func toneColor(_ tone: String, p: NativePalette) -> Color {
        switch tone {
        case "danger": theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        case "warning": theme.swiftUIColor("state-waiting", fallback: .orange)
        case "done": theme.swiftUIColor("state-done", fallback: .green)
        case "info": Color(.sRGB, red: 0.31, green: 0.65, blue: 0.99, opacity: 1)
        case "accent": p.accent
        default: p.secondaryText
        }
    }

    private func buildChrome(summary: HomeSummary?, spaces: [API.ChatSpace]) -> NativeChrome {
        let optedInHrefs = AppsHomeLogic.decodePinnedToolHrefs(pinnedSecondaryToolsRaw)
        let appsEntry = context.store.entry(Self.appsRequest)
        return NativeChrome(
            title: "Home",
            navigator: HomeLogic.navModel(
                summary: summary,
                spaces: spaces,
                lens: lens,
                apps: appsEntry.data?.apps ?? [],
                appsLoading: appsEntry.isFetching && appsEntry.data == nil,
                search: navSearch,
                showSecondaryTools: showSecondaryTools,
                optedInToolHrefs: optedInHrefs
            )
        )
    }

    private func handleCommand(_ command: NativeCommand) {
        guard let intent = HomeLogic.sidebarIntent(for: command) else { return }
        switch intent {
        case .navigate(let path, let newTab):
            if newTab { context.openInNewTab(path) } else { context.navigate(path) }
        case .newApp:
            showNewAppSheet = true
        case .openStandalone(let slug):
            context.openStandaloneCustomApp(slug: slug)
        case .deleteApp(let slug):
            deleteTarget = context.store.entry(Self.appsRequest).data?.apps.first(where: { $0.slug == slug })
        case .search(let value):
            navSearch = value
        }
    }

    private func deleteApp(_ app: API.CustomAppSummary) {
        deleteTarget = nil
        Task {
            do {
                _ = try await context.store.mutate(
                    API.deleteCustomApp(slug: app.slug),
                    invalidating: QueryInvalidation(resources: ["custom-apps", "home"])
                )
                context.closeStandaloneCustomApp(slug: app.slug)
                _ = await context.store.refetch(Self.appsRequest)
                context.showToast(ToastItemModel(id: "home.app.del.\(app.slug)", title: "Deleted \(app.name)", tone: .success))
            } catch {
                let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                context.showToast(ToastItemModel(id: "home.app.del.\(app.slug)", title: "Couldn\u{2019}t delete \(app.name)", description: msg, tone: .error))
            }
        }
    }

    private func watch() {
        let store = context.store
        for key in watched { store.stopObserving(key) }
        var keys: [QueryKey] = []
        func track<V: Sendable>(_ req: APIRequest<V>) {
            store.observe(req)
            store.load(req)
            keys.append(req.key)
        }
        track(summaryRequest)
        track(Self.personasRequest)
        track(Self.spacesRequest)
        track(Self.repositoriesRequest)
        track(Self.appsRequest)
        watched = keys
    }
}
