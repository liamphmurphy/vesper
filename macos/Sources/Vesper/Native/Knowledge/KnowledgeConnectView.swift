import SwiftUI
import VesperCore

// MARK: - Keep Notes Connected (/knowledge/connect)

struct KnowledgeConnectView: View {
    enum Tab: String, CaseIterable, Identifiable {
        case unresolved = "Unresolved links"
        case orphans = "Orphans"
        var id: String { rawValue }
    }

    private static let librarianName = "Weekly Knowledge librarian"
    private static let librarianPrompt =
        "Call librarian_pass with all: true. It proposes links for unlinked mentions and reports orphans and unresolved links; every change arrives as a suggestion for me to review. Then summarise what it found in a few lines."

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    let controller: KnowledgeShellController

    @State private var tab: Tab = .unresolved
    @State private var librarianError: String?
    @State private var creatingTarget: String?

    private static let scheduledTasksRequest = API.listScheduledTasks()
    private static let orphansRequest = KnowledgeAPI.listPages(orphans: true, limit: 100)

    var body: some View {
        let p = theme.palette
        let netEntry = context.store.entry(controller.networkRequest)
        let orphansEntry = context.store.entry(Self.orphansRequest)
        let tasksEntry = context.store.entry(Self.scheduledTasksRequest)
        let unresolved = netEntry.data.map { KnowledgeShellLogic.unresolvedTargets(in: $0) } ?? []
        let orphanRows = orphansEntry.data?.rows ?? []
        let librarianTask = (tasksEntry.data?.tasks ?? []).first(where: { $0.name == Self.librarianName })

        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    HStack(spacing: 10) {
                        Image(systemName: "link")
                            .font(.system(size: 18))
                            .foregroundStyle(p.accent)
                        Text("Keep notes connected")
                            .vesperText(.display, theme)
                            .foregroundStyle(p.text)
                    }

                    librarianCard(task: librarianTask)

                    Picker("Connect tab", selection: $tab) {
                        Text("Unresolved links (\(unresolved.count))").tag(Tab.unresolved)
                        Text("Orphans (\(orphanRows.count))").tag(Tab.orphans)
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .frame(maxWidth: 340)

                    switch tab {
                    case .unresolved:
                        unresolvedList(netEntry: netEntry, unresolved: unresolved)
                    case .orphans:
                        orphansList(orphansEntry: orphansEntry, rows: orphanRows)
                    }
                }
                .frame(maxWidth: 880, alignment: .leading)
                .padding(.horizontal, 28)
                .padding(.vertical, 28)
                .frame(maxWidth: .infinity, alignment: .center)
            }

            Divider().overlay(p.border)
            HStack {
                Text("Private pages are only checked against your own pages")
                Spacer()
                Text("\(unresolved.count) unresolved \u{00B7} \(orphanRows.count) orphans")
            }
            .font(.system(size: theme.pointSize(.micro) + 1))
            .foregroundStyle(p.tertiaryText)
            .padding(.horizontal, 14)
            .frame(height: 24)
            .background(theme.swiftUIColor("surface-sunken", fallback: p.surface))
        }
        .task {
            context.store.load(controller.networkRequest)
            context.store.load(Self.orphansRequest)
            context.store.load(Self.scheduledTasksRequest)
        }
        .onAppear {
            context.store.observe(controller.networkRequest)
            context.store.observe(Self.orphansRequest)
            context.store.observe(Self.scheduledTasksRequest)
        }
        .onChange(of: controller.viewMode) { oldMode, newMode in
            context.store.stopObserving(KnowledgeAPI.getNetwork(includeAgent: oldMode == .agent).key)
            let nextNet = KnowledgeAPI.getNetwork(includeAgent: newMode == .agent)
            context.store.observe(nextNet)
            context.store.load(nextNet)
        }
        .onDisappear {
            context.store.stopObserving(controller.networkRequest.key)
            context.store.stopObserving(Self.orphansRequest.key)
            context.store.stopObserving(Self.scheduledTasksRequest.key)
        }
    }

    private func librarianCard(task: API.ScheduledTask?) -> some View {
        let p = theme.palette
        return HStack(spacing: 14) {
            Image(systemName: "lightbulb")
                .font(.system(size: 18))
                .foregroundStyle(p.accent)
                .frame(width: 36, height: 36)
                .background(theme.swiftUIColor("accent-soft", fallback: p.selected), in: Circle())

            VStack(alignment: .leading, spacing: 3) {
                Text(task.map { "Weekly librarian pass \u{00B7} Mondays \($0.atTime)" } ?? "Weekly librarian pass")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                Text(task != nil
                     ? "A persona proposes links for unlinked mentions and lists orphans. Suggestions wait for you in Needs you."
                     : "Have a persona propose the links you missed once a week. Nothing changes until you accept it.")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                if let librarianError {
                    Text(librarianError)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                }
            }

            Spacer()

            if let task {
                Button("Run now") {
                    Task {
                        librarianError = nil
                        do {
                            _ = try await context.store.mutate(
                                API.runScheduledTask(id: task.id),
                                invalidating: QueryInvalidation(resources: ["scheduled-tasks"])
                            )
                            context.showToast(ToastItemModel(id: "knowledge.librarian.run", title: "Librarian started", tone: .success))
                        } catch {
                            librarianError = (error as? APIError)?.userMessage ?? error.localizedDescription
                        }
                    }
                }
                .buttonStyle(.vesper())
            } else {
                Button("Set it up") {
                    Task {
                        librarianError = nil
                        do {
                            let body = API.ScheduledTaskInput(
                                atTime: "09:00",
                                enabled: true,
                                frequency: .weekly,
                                instructions: Self.librarianPrompt,
                                kind: .prompt,
                                name: Self.librarianName,
                                timezone: TimeZone.current.identifier,
                                weekdays: [1]
                            )
                            _ = try await context.store.mutate(
                                API.createScheduledTask(body: body),
                                invalidating: QueryInvalidation(resources: ["scheduled-tasks"])
                            )
                        } catch {
                            librarianError = (error as? APIError)?.userMessage ?? error.localizedDescription
                        }
                    }
                }
                .buttonStyle(.vesper(.primary))
            }
        }
        .padding(14)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
    }

    @ViewBuilder
    private func unresolvedList(netEntry: QueryEntry<KnowledgeNetwork>, unresolved: [KnowledgeUnresolvedTarget]) -> some View {
        let p = theme.palette
        Text("Links to pages that don\u{2019}t exist yet. Create one and every link to it starts working.")
            .vesperText(.small, theme)
            .foregroundStyle(p.secondaryText)

        if let error = netEntry.error, netEntry.data == nil {
            QueryErrorView(message: error.userMessage) {
                Task { _ = await context.store.refetch(controller.networkRequest) }
            }
        } else if netEntry.data == nil {
            SkeletonBar(height: 44)
        } else if unresolved.isEmpty {
            Text("Every link resolves.")
                .vesperText(.body, theme)
                .foregroundStyle(p.tertiaryText)
                .padding(.vertical, 20)
        } else {
            VStack(spacing: 8) {
                ForEach(unresolved) { target in
                    HStack(spacing: 12) {
                        VStack(alignment: .leading, spacing: 3) {
                            Text(target.name)
                                .font(.system(size: theme.pointSize(.body), weight: .medium))
                                .foregroundStyle(p.accent)
                            let srcSummary = target.sources.prefix(3).map(\.title).joined(separator: ", ")
                                + (target.sources.count > 3 ? " and \(target.sources.count - 3) more" : "")
                            if !srcSummary.isEmpty {
                                Text("from \(srcSummary)")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(p.tertiaryText)
                                    .lineLimit(1)
                            }
                        }
                        Spacer()
                        Text("\(target.sources.count) \(target.sources.count == 1 ? "page" : "pages")")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.tertiaryText)
                        Button(creatingTarget == target.name ? "Creating\u{2026}" : "Create page") {
                            creatingTarget = target.name
                            let pageTitle = KnowledgeShellLogic.nameOf(target.name)
                            Task {
                                defer { creatingTarget = nil }
                                do {
                                    let page = try await context.store.mutate(
                                        KnowledgeAPI.createPage(KnowledgePageInput(title: pageTitle, path: target.name, bodyMd: "")),
                                        invalidating: KnowledgeAPI.invalidation
                                    )
                                    context.navigate(KnowledgeShellLogic.pageHref(id: page.id, title: page.title))
                                } catch {
                                    controller.showErrorToast(id: "knowledge.connect.create", title: "Couldn\u{2019}t create page", error: error, in: context)
                                }
                            }
                        }
                        .buttonStyle(.vesper())
                        .disabled(creatingTarget != nil)
                    }
                    .padding(12)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
                    .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
                }
            }
        }
    }

    @ViewBuilder
    private func orphansList(orphansEntry: QueryEntry<KnowledgePageTable>, rows: [KnowledgePageRow]) -> some View {
        let p = theme.palette
        Text("Pages with no links in or out. Link them from a structure page, or let the librarian propose links.")
            .vesperText(.small, theme)
            .foregroundStyle(p.secondaryText)

        if let error = orphansEntry.error, orphansEntry.data == nil {
            QueryErrorView(message: error.userMessage) {
                Task { _ = await context.store.refetch(Self.orphansRequest) }
            }
        } else if orphansEntry.data == nil {
            SkeletonBar(height: 44)
        } else if rows.isEmpty {
            Text("No orphans: every page links somewhere.")
                .vesperText(.body, theme)
                .foregroundStyle(p.tertiaryText)
                .padding(.vertical, 20)
        } else {
            VStack(spacing: 0) {
                ForEach(rows) { row in
                    Button {
                        controller.openPage(row, in: context)
                    } label: {
                        HStack(spacing: 10) {
                            Image(systemName: KnowledgeShellLogic.pageSymbol(for: row))
                                .foregroundStyle(p.tertiaryText)
                            Text(KnowledgeShellLogic.displayTitle(for: row))
                                .vesperText(.body, theme)
                                .foregroundStyle(p.text)
                            Spacer()
                            Text(KnowledgeShellLogic.folderDisplay(of: row.path))
                                .vesperText(.small, theme)
                                .foregroundStyle(p.tertiaryText)
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 10)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    Divider().overlay(p.rowBorder)
                }
            }
        }
    }
}
