import SwiftUI
import VesperCore

/// Where a Needs You row leads: the item's detail, looked up by id in the store so it follows
/// live updates (and shows "done" once the item is resolved elsewhere).
enum NeedsYouRoute: Hashable {
    case inbox(String)
    case push(String)
    case prReview(String)
    case mailDraft(String)
    case calendar(String)
    case knowledge(String)
    case decision(String)
}

/// Everything waiting on the person that the phone can act on, grouped by kind. The tab badge is
/// the total across all groups.
struct NeedsYouView: View {
    let connection: CompanionConnectionManager
    @Binding var badgeCount: Int

    @State private var store: NeedsYouStore
    @State private var showClearDialog = false
    @State private var clearHapticTick = 0

    init(connection: CompanionConnectionManager, badgeCount: Binding<Int>) {
        self.connection = connection
        self._badgeCount = badgeCount
        self._store = State(initialValue: NeedsYouStore(connection: connection))
    }

    var body: some View {
        NavigationStack {
            List {
                if let message = store.errorMessage {
                    Text(message)
                        .font(.callout)
                        .foregroundStyle(.red)
                }
                let sections = CompanionNeedsYouLogic.sections(store.items)
                if sections.isEmpty {
                    if store.loadedOnce || !store.loading {
                        ContentUnavailableView(
                            "All Clear",
                            systemImage: "checkmark.circle",
                            description: Text("Nothing is waiting on you right now.")
                        )
                    }
                } else {
                    ForEach(sections, id: \.kind) { section in
                        Section {
                            rows(for: section.kind)
                        } header: {
                            Label("\(section.kind.label) (\(section.count))", systemImage: section.kind.systemImage)
                        }
                    }
                }
                if !store.failedKinds.isEmpty, store.loadedOnce {
                    Section {
                        Text("Couldn't load \(store.failedKinds.map(\.label).joined(separator: ", ")). Pull to retry.")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    }
                }
            }
            .navigationTitle("Needs You")
            .toolbar {
                let clearSummary = CompanionNeedsYouLogic.clearSummary(store.items)
                if !clearSummary.isEmpty {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button(store.clearing ? "Clearing…" : "Clear All") {
                            showClearDialog = true
                        }
                        .disabled(store.clearing)
                    }
                }
            }
            .confirmationDialog("Clear Needs You", isPresented: $showClearDialog, titleVisibility: .visible) {
                let clearSummary = CompanionNeedsYouLogic.clearSummary(store.items)
                if clearSummary.inboxCount > 0 {
                    Button("Clear Inbox Needs You (\(clearSummary.inboxCount))") {
                        Task {
                            await store.clearInboxNeedsYou()
                            clearHapticTick += 1
                        }
                    }
                }
                if clearSummary.nonInboxClearableCount > 0 {
                    Button("Clear All (\(clearSummary.totalClearableCount))", role: .destructive) {
                        Task {
                            await store.clearAllNeedsYou()
                            clearHapticTick += 1
                        }
                    }
                }
                Button("Cancel", role: .cancel) {}
            } message: {
                let clearSummary = CompanionNeedsYouLogic.clearSummary(store.items)
                if clearSummary.nonInboxClearableCount > 0 {
                    Text(
                        clearSummary.skippedDecisionsCount > 0
                            ? "Marks Inbox items done and declines/dismisses pending pushes, PR reviews, mail drafts, calendar proposals, and Knowledge reviews. Due decision reviews stay until recorded."
                            : "Marks Inbox items done and declines/dismisses pending pushes, PR reviews, mail drafts, calendar proposals, and Knowledge reviews."
                    )
                } else {
                    Text("Marks all open Inbox Needs You items done without denying approvals or deleting work.")
                }
            }
            .navigationDestination(for: NeedsYouRoute.self) { route in
                NeedsYouDetailView(store: store, route: route)
            }
            .refreshable { await store.load() }
            .task(id: connection.state) { await store.load() }
            .onChange(of: connection.eventVersion) { _, _ in store.scheduleRefresh() }
            .onChange(of: store.total, initial: true) { _, total in badgeCount = total }
            .sensoryFeedback(.warning, trigger: clearHapticTick)
        }
    }

    @ViewBuilder
    private func rows(for kind: CompanionNeedsYouLogic.Kind) -> some View {
        switch kind {
        case .inbox:
            ForEach(store.items.inbox, id: \.id) { item in
                NavigationLink(value: NeedsYouRoute.inbox(item.id)) {
                    InboxItemRow(
                        item: item,
                        spaceName: item.spaceId.flatMap { store.spaceNamesById[$0] }
                    )
                }
            }
        case .pushes:
            ForEach(store.items.pushRequests) { req in
                NavigationLink(value: NeedsYouRoute.push(req.id)) {
                    NeedsYouRow(
                        pill: "Push",
                        title: req.title.isEmpty ? req.branch : req.title,
                        subtitle: [ChatCodeReviewLogic.repoName(req.repository), req.branch, req.persona?.name]
                            .compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · "),
                        createdAt: req.createdAt
                    )
                }
            }
        case .prReviews:
            ForEach(store.items.prReviews) { review in
                NavigationLink(value: NeedsYouRoute.prReview(review.id)) {
                    NeedsYouRow(
                        pill: PRWorkbenchLogic.reviewEventLabel(review.draftEvent),
                        title: review.title.isEmpty ? "\(review.repoName)#\(review.prNumber)" : review.title,
                        subtitle: "\(review.repoOwner)/\(review.repoName)#\(review.prNumber)",
                        createdAt: review.createdAt
                    )
                }
            }
        case .mailDrafts:
            ForEach(store.items.mailDrafts) { draft in
                NavigationLink(value: NeedsYouRoute.mailDraft(draft.id)) {
                    NeedsYouRow(
                        pill: draft.inReplyTo.isEmpty ? "Draft" : "Reply",
                        title: draft.subject.isEmpty ? "(No subject)" : draft.subject,
                        subtitle: "To: \(MailComposeLogic.formatAddressList(draft.to))",
                        createdAt: draft.createdAt
                    )
                }
            }
        case .calendar:
            ForEach(store.items.calendarProposals) { proposal in
                let summary = CalendarLogic.proposalSummary(proposal)
                NavigationLink(value: NeedsYouRoute.calendar(proposal.id)) {
                    NeedsYouRow(
                        pill: NeedsYouFormat.proposalKindLabel(proposal.kind),
                        title: summary.title,
                        subtitle: summary.detail,
                        createdAt: proposal.createdAt
                    )
                }
            }
        case .knowledge:
            ForEach(store.items.knowledgeReviews) { review in
                NavigationLink(value: NeedsYouRoute.knowledge(review.id)) {
                    NeedsYouRow(
                        pill: review.state == "suggested" ? "Suggestion" : "Page review",
                        title: review.pageTitle.isEmpty ? review.pagePath : review.pageTitle,
                        subtitle: NeedsYouFormat.knowledgeSubtitle(review),
                        createdAt: review.createdAt
                    )
                }
            }
        case .decisions:
            ForEach(store.items.decisions) { decision in
                NavigationLink(value: NeedsYouRoute.decision(decision.id)) {
                    NeedsYouRow(
                        pill: "Review due",
                        title: decision.title,
                        subtitle: decision.chosenOption.isEmpty ? decision.decisionSummary : decision.chosenOption,
                        createdAt: decision.reviewDueAt
                    )
                }
            }
        }
    }
}

/// One row: a kind pill, how long it has waited, a title and a one-line subtitle.
struct NeedsYouRow: View {
    let pill: String
    let title: String
    let subtitle: String
    let createdAt: String

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                NeedsYouPill(text: pill)
                Spacer()
                Text(APIDate.waited(createdAt))
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
            Text(title)
                .font(.body.weight(.medium))
                .lineLimit(2)
            if !subtitle.isEmpty {
                Text(subtitle)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }
        }
        .padding(.vertical, 2)
    }
}

struct NeedsYouPill: View {
    let text: String
    var tint: Color = .accentColor

    var body: some View {
        Text(text)
            .font(.caption2.weight(.semibold))
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(tint.opacity(0.14), in: Capsule())
    }
}

enum NeedsYouFormat {
    static func proposalKindLabel(_ kind: String) -> String {
        switch kind {
        case "create_event": "New event"
        case "update_event": "Update event"
        case "delete_event": "Delete event"
        case "create_reminder": "New reminder"
        case "complete_reminder": "Complete reminder"
        default: kind.replacingOccurrences(of: "_", with: " ").capitalized
        }
    }

    static func knowledgeSubtitle(_ review: PendingKnowledgeReview) -> String {
        let pending = review.pendingChangeIndices.count
        let changes = pending > 0 ? "\(pending) change\(pending == 1 ? "" : "s") pending" : nil
        return [review.note.isEmpty ? nil : review.note, changes].compactMap { $0 }.joined(separator: " · ")
    }
}
