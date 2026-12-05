import SwiftUI
import VesperCore

// MARK: - In-Chat Calendar Proposal Card & Modal

/// Renders pending calendar/reminder proposals created during this chat right inside the
/// transcript, so the user can inspect details in a modal and approve or reject one or all
/// events without leaving chat.
struct ChatCalendarProposalsCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let proposals: [CalendarProposal]

    @State private var busyIds: Set<String> = []
    @State private var approvingAll = false
    @State private var errorMessage: String?
    @State private var inspectedProposal: CalendarProposal?
    @State private var showingBatchModal = false

    private var pendingProposals: [CalendarProposal] {
        proposals.filter { $0.status == "pending" }
    }

    var body: some View {
        if pendingProposals.count == 1, let single = pendingProposals.first {
            singleProposalCard(single)
                .sheet(item: $inspectedProposal) { proposal in
                    ChatCalendarProposalModalSheet(
                        proposal: proposal,
                        isBusy: busyIds.contains(proposal.id),
                        onApprove: {
                            Task {
                                if await decideSingle(proposal, approve: true) {
                                    inspectedProposal = nil
                                }
                            }
                        },
                        onReject: {
                            Task {
                                if await decideSingle(proposal, approve: false) {
                                    inspectedProposal = nil
                                }
                            }
                        }
                    )
                    .environment(context)
                }
        } else if pendingProposals.count > 1 {
            multiProposalCard(pendingProposals)
                .sheet(item: $inspectedProposal) { proposal in
                    ChatCalendarProposalModalSheet(
                        proposal: proposal,
                        isBusy: busyIds.contains(proposal.id) || approvingAll,
                        onApprove: {
                            Task {
                                if await decideSingle(proposal, approve: true) {
                                    inspectedProposal = nil
                                }
                            }
                        },
                        onReject: {
                            Task {
                                if await decideSingle(proposal, approve: false) {
                                    inspectedProposal = nil
                                }
                            }
                        }
                    )
                    .environment(context)
                }
                .sheet(isPresented: $showingBatchModal) {
                    ChatCalendarBatchReviewModalSheet(
                        proposals: pendingProposals,
                        busyIds: busyIds,
                        approvingAll: approvingAll,
                        onApprove: { proposal in
                            Task { _ = await decideSingle(proposal, approve: true) }
                        },
                        onReject: { proposal in
                            Task { _ = await decideSingle(proposal, approve: false) }
                        },
                        onApproveAll: {
                            Task {
                                if await approveAll(pendingProposals) {
                                    showingBatchModal = false
                                }
                            }
                        }
                    )
                    .environment(context)
                }
        }
    }

    // MARK: - Single Proposal Card

    private func singleProposalCard(_ proposal: CalendarProposal) -> some View {
        let p = theme.palette
        let details = CalendarLogic.proposalDetails(proposal)
        let busy = busyIds.contains(proposal.id)
        let amberFg = theme.swiftUIColor("pill-human-fg", fallback: .orange)

        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: proposalIcon(proposal.kind))
                    .foregroundStyle(amberFg)
                Text(details.title)
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(2)
                Spacer(minLength: 8)
                TonePill(label: details.kindLabel, tone: "human")
            }

            HStack(alignment: .top, spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                    if let dateTime = details.dateTimeText {
                        Label(dateTime, systemImage: "clock")
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.text)
                    }
                    HStack(spacing: 12) {
                        if let cal = details.calendarName {
                            Label(cal, systemImage: "calendar")
                                .font(.system(size: theme.pointSize(.small)))
                                .foregroundStyle(p.secondaryText)
                        }
                        if let loc = proposal.chatLocationLabel(fallback: details.location) {
                            Label(loc, systemImage: "mappin.and.ellipse")
                                .font(.system(size: theme.pointSize(.small)))
                                .foregroundStyle(p.secondaryText)
                                .lineLimit(1)
                        }
                    }
                    if let reason = details.reason {
                        Text(reason)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.secondaryText)
                            .lineLimit(2)
                    }
                    if let notes = details.notes {
                        Text(notes)
                            .font(.system(size: theme.pointSize(.micro)))
                            .foregroundStyle(p.tertiaryText)
                            .lineLimit(2)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                if let coords = proposal.chatLocationCoords {
                    EventMiniMapThumbnail(lat: coords.lat, lng: coords.lng, pinColor: amberFg)
                }
            }

            HStack(spacing: 8) {
                Button("Approve") {
                    Task { _ = await decideSingle(proposal, approve: true) }
                }
                .buttonStyle(.vesper(.approve))
                .disabled(busy)

                Button("Reject") {
                    Task { _ = await decideSingle(proposal, approve: false) }
                }
                .buttonStyle(.vesper(.danger))
                .disabled(busy)

                Button("Review\u{2026}") {
                    inspectedProposal = proposal
                }
                .buttonStyle(.vesper())
                .disabled(busy)

                if busy {
                    ProgressView().controlSize(.small)
                }
                Spacer()

                if let coords = proposal.chatLocationCoords {
                    Button("Open in Apple Maps \u{2197}") {
                        VesperMapKit.openInAppleMaps(
                            title: proposal.chatLocationTitle ?? details.title,
                            lat: coords.lat,
                            lng: coords.lng
                        )
                    }
                    .buttonStyle(.vesper())
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .padding(12)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(amberFg.opacity(0.35)))
    }

    // MARK: - Multi Proposal Card

    private func multiProposalCard(_ items: [CalendarProposal]) -> some View {
        let p = theme.palette
        let amberFg = theme.swiftUIColor("pill-human-fg", fallback: .orange)
        let amberBg = theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.08))

        return VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .center, spacing: 8) {
                Image(systemName: "calendar.badge.plus")
                    .foregroundStyle(amberFg)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Calendar Events to Approve (\(items.count))")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                    Text("Review before adding to your calendar")
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.secondaryText)
                }
                Spacer(minLength: 8)

                Button("Review All\u{2026}") {
                    showingBatchModal = true
                }
                .buttonStyle(.vesper())
                .disabled(approvingAll)

                Button("Approve All (\(items.count))") {
                    Task { _ = await approveAll(items) }
                }
                .buttonStyle(.vesper(.approve))
                .disabled(approvingAll || !busyIds.isEmpty)
            }

            VStack(alignment: .leading, spacing: 6) {
                ForEach(items) { proposal in
                    let details = CalendarLogic.proposalDetails(proposal)
                    let rowBusy = approvingAll || busyIds.contains(proposal.id)

                    HStack(alignment: .center, spacing: 10) {
                        Button {
                            inspectedProposal = proposal
                        } label: {
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: 6) {
                                    Text(details.title)
                                        .font(.system(size: theme.pointSize(.body), weight: .medium))
                                        .foregroundStyle(p.text)
                                        .lineLimit(1)
                                    if proposal.kind != "create_event" {
                                        TonePill(label: details.kindLabel, tone: "human")
                                    }
                                }
                                HStack(spacing: 8) {
                                    if let dateTime = details.dateTimeText {
                                        Label(dateTime, systemImage: "clock")
                                            .font(.system(size: theme.pointSize(.micro)))
                                            .foregroundStyle(p.secondaryText)
                                    }
                                    if let cal = details.calendarName {
                                        Label(cal, systemImage: "calendar")
                                            .font(.system(size: theme.pointSize(.micro)))
                                            .foregroundStyle(p.tertiaryText)
                                    }
                                    if let loc = proposal.chatLocationLabel(fallback: details.location) {
                                        Label(loc, systemImage: "mappin.and.ellipse")
                                            .font(.system(size: theme.pointSize(.micro)))
                                            .foregroundStyle(p.tertiaryText)
                                            .lineLimit(1)
                                    }
                                }
                                if let reason = details.reason {
                                    Text(reason)
                                        .font(.system(size: theme.pointSize(.micro)))
                                        .foregroundStyle(p.tertiaryText)
                                        .lineLimit(1)
                                }
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)

                        HStack(spacing: 6) {
                            if rowBusy {
                                ProgressView().controlSize(.small)
                            } else {
                                Button("Reject") {
                                    Task { _ = await decideSingle(proposal, approve: false) }
                                }
                                .buttonStyle(.vesper())
                                .controlSize(.small)

                                Button("Approve") {
                                    Task { _ = await decideSingle(proposal, approve: true) }
                                }
                                .buttonStyle(.vesper(.approve))
                                .controlSize(.small)
                            }
                        }
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                }
            }

            if approvingAll {
                HStack(spacing: 6) {
                    ProgressView().controlSize(.small)
                    Text("Approving \(items.count) calendar proposals\u{2026}")
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.secondaryText)
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .padding(12)
        .background(amberBg, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(amberFg.opacity(0.35)))
    }

    // MARK: - Actions

    @MainActor
    private func decideSingle(_ proposal: CalendarProposal, approve: Bool) async -> Bool {
        guard !busyIds.contains(proposal.id), !approvingAll else { return false }
        busyIds.insert(proposal.id)
        errorMessage = nil
        defer { busyIds.remove(proposal.id) }

        do {
            if approve {
                _ = try await context.store.mutate(
                    CalendarAPI.approveProposal(id: proposal.id),
                    invalidating: QueryInvalidation(resources: ["calendar", "home"])
                )
                context.showToast(
                    ToastItemModel(
                        id: "chat.calendar.approved.\(proposal.id)",
                        title: "Event added to calendar",
                        tone: .success
                    )
                )
            } else {
                _ = try await context.store.mutate(
                    CalendarAPI.rejectProposal(id: proposal.id),
                    invalidating: QueryInvalidation(resources: ["calendar", "home"])
                )
                context.showToast(
                    ToastItemModel(
                        id: "chat.calendar.rejected.\(proposal.id)",
                        title: "Calendar proposal rejected",
                        tone: .neutral
                    )
                )
            }
            return true
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            return false
        }
    }

    @MainActor
    private func approveAll(_ items: [CalendarProposal]) async -> Bool {
        guard !approvingAll, !items.isEmpty else { return false }
        approvingAll = true
        errorMessage = nil
        defer { approvingAll = false }

        do {
            let result = try await context.store.mutate(
                CalendarAPI.approveProposalsBatch(ids: items.map(\.id)),
                invalidating: QueryInvalidation(resources: ["calendar", "home"])
            )
            let approvedCount = result.approved.count
            let failedCount = result.failed.count
            if approvedCount > 0 {
                let label = approvedCount == 1 ? "1 event added to calendar" : "\(approvedCount) events added to calendar"
                context.showToast(
                    ToastItemModel(
                        id: "chat.calendar.approved.batch.\(chatId)",
                        title: label,
                        description: failedCount > 0 ? "\(failedCount) could not be approved" : nil,
                        tone: failedCount > 0 ? .neutral : .success
                    )
                )
            }
            if let firstFailure = result.failed.first {
                errorMessage = failedCount == 1
                    ? firstFailure.error
                    : "\(failedCount) proposals failed: \(firstFailure.error)"
                return false
            }
            return true
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            return false
        }
    }

    private func proposalIcon(_ kind: String) -> String {
        switch kind {
        case "create_reminder", "complete_reminder": return "checklist"
        case "delete_event": return "calendar.badge.minus"
        default: return "calendar.badge.plus"
        }
    }
}

// MARK: - Single Event Review Modal Sheet

private struct ChatCalendarProposalModalSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.vesperTheme) private var theme

    let proposal: CalendarProposal
    let isBusy: Bool
    let onApprove: () -> Void
    let onReject: () -> Void

    var body: some View {
        let p = theme.palette
        let details = CalendarLogic.proposalDetails(proposal)
        let amberFg = theme.swiftUIColor("pill-human-fg", fallback: .orange)

        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                Image(systemName: "calendar.badge.plus")
                    .font(.system(size: 16, weight: .semibold))
                    .foregroundStyle(amberFg)
                VStack(alignment: .leading, spacing: 2) {
                    Text(details.title)
                        .font(.system(size: theme.pointSize(.title), weight: .semibold))
                        .foregroundStyle(p.text)
                    Text(details.kindLabel)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                }
                Spacer()
                Button {
                    dismiss()
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(p.secondaryText)
                }
                .buttonStyle(.plain)
                .keyboardShortcut(.cancelAction)
            }
            .padding(16)

            Divider()

            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    if let dateTime = details.dateTimeText {
                        detailRow(icon: "clock", label: "When", value: dateTime)
                    }
                    if let cal = details.calendarName {
                        detailRow(icon: "calendar", label: "Calendar", value: cal)
                    }
                    if let loc = proposal.chatLocationLabel(fallback: details.location) {
                        detailRow(icon: "mappin.and.ellipse", label: "Location", value: loc)
                    }
                    if let coords = proposal.chatLocationCoords {
                        HStack(alignment: .center, spacing: 10) {
                            EventMiniMapThumbnail(lat: coords.lat, lng: coords.lng, pinColor: amberFg)
                            Button("Open in Apple Maps \u{2197}") {
                                VesperMapKit.openInAppleMaps(
                                    title: proposal.chatLocationTitle ?? details.title,
                                    lat: coords.lat,
                                    lng: coords.lng
                                )
                            }
                            .buttonStyle(.vesper())
                        }
                        .padding(.leading, 26)
                    }
                    if let reason = details.reason {
                        detailRow(icon: "sparkles", label: "Why proposed", value: reason)
                    }
                    if let notes = details.notes {
                        VStack(alignment: .leading, spacing: 4) {
                            Label("Notes", systemImage: "note.text")
                                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                .foregroundStyle(p.secondaryText)
                            Text(notes)
                                .font(.system(size: theme.pointSize(.body)))
                                .foregroundStyle(p.text)
                                .textSelection(.enabled)
                                .padding(10)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                        }
                    }
                }
                .padding(16)
            }

            Divider()

            HStack(spacing: 8) {
                Button("Close") { dismiss() }
                    .buttonStyle(.vesper())
                Spacer()
                if isBusy {
                    ProgressView().controlSize(.small)
                }
                Button("Reject", action: onReject)
                    .buttonStyle(.vesper(.danger))
                    .disabled(isBusy)
                Button("Approve Event", action: onApprove)
                    .buttonStyle(.vesper(.approve))
                    .disabled(isBusy)
                    .keyboardShortcut(.defaultAction)
            }
            .padding(16)
        }
        .frame(minWidth: 440, idealWidth: 480, maxWidth: 540, minHeight: 280, idealHeight: 340)
        .background(p.background)
    }

    private func detailRow(icon: String, label: String, value: String) -> some View {
        let p = theme.palette
        return HStack(alignment: .top, spacing: 10) {
            Image(systemName: icon)
                .foregroundStyle(p.secondaryText)
                .frame(width: 16, alignment: .center)
                .padding(.top, 2)
            VStack(alignment: .leading, spacing: 2) {
                Text(label)
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                    .foregroundStyle(p.secondaryText)
                Text(value)
                    .font(.system(size: theme.pointSize(.body)))
                    .foregroundStyle(p.text)
                    .textSelection(.enabled)
            }
            Spacer(minLength: 0)
        }
    }
}

// MARK: - Multi-Event Batch Review Modal Sheet

private struct ChatCalendarBatchReviewModalSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.vesperTheme) private var theme

    let proposals: [CalendarProposal]
    let busyIds: Set<String>
    let approvingAll: Bool
    let onApprove: (CalendarProposal) -> Void
    let onReject: (CalendarProposal) -> Void
    let onApproveAll: () -> Void

    var body: some View {
        let p = theme.palette
        let amberFg = theme.swiftUIColor("pill-human-fg", fallback: .orange)

        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                Image(systemName: "calendar.badge.plus")
                    .font(.system(size: 16, weight: .semibold))
                    .foregroundStyle(amberFg)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Review Calendar Events (\(proposals.count))")
                        .font(.system(size: theme.pointSize(.title), weight: .semibold))
                        .foregroundStyle(p.text)
                    Text("Approve individually or add all to your calendar at once")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                }
                Spacer()
                Button {
                    dismiss()
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(p.secondaryText)
                }
                .buttonStyle(.plain)
                .keyboardShortcut(.cancelAction)
            }
            .padding(16)

            Divider()

            ScrollView {
                VStack(alignment: .leading, spacing: 10) {
                    ForEach(proposals) { proposal in
                        let details = CalendarLogic.proposalDetails(proposal)
                        let rowBusy = approvingAll || busyIds.contains(proposal.id)

                        VStack(alignment: .leading, spacing: 6) {
                            HStack(alignment: .top, spacing: 8) {
                                VStack(alignment: .leading, spacing: 3) {
                                    HStack(spacing: 6) {
                                        Text(details.title)
                                            .font(.system(size: theme.pointSize(.body), weight: .semibold))
                                            .foregroundStyle(p.text)
                                        TonePill(label: details.kindLabel, tone: "human")
                                    }
                                    if let dateTime = details.dateTimeText {
                                        Label(dateTime, systemImage: "clock")
                                            .font(.system(size: theme.pointSize(.small)))
                                            .foregroundStyle(p.secondaryText)
                                    }
                                }
                                Spacer(minLength: 8)
                                HStack(spacing: 6) {
                                    Button("Reject") { onReject(proposal) }
                                        .buttonStyle(.vesper())
                                        .controlSize(.small)
                                        .disabled(rowBusy)
                                    Button("Approve") { onApprove(proposal) }
                                        .buttonStyle(.vesper(.approve))
                                        .controlSize(.small)
                                        .disabled(rowBusy)
                                }
                            }

                            HStack(spacing: 12) {
                                if let cal = details.calendarName {
                                    Label(cal, systemImage: "calendar")
                                        .font(.system(size: theme.pointSize(.micro)))
                                        .foregroundStyle(p.secondaryText)
                                }
                                if let loc = proposal.chatLocationLabel(fallback: details.location) {
                                    Label(loc, systemImage: "mappin.and.ellipse")
                                        .font(.system(size: theme.pointSize(.micro)))
                                        .foregroundStyle(p.secondaryText)
                                }
                            }

                            if let reason = details.reason {
                                Text(reason)
                                    .font(.system(size: theme.pointSize(.small)))
                                    .foregroundStyle(p.secondaryText)
                            }
                            if let notes = details.notes {
                                Text(notes)
                                    .font(.system(size: theme.pointSize(.micro)))
                                    .foregroundStyle(p.tertiaryText)
                                    .textSelection(.enabled)
                            }
                        }
                        .padding(12)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                    }
                }
                .padding(16)
            }

            Divider()

            HStack(spacing: 8) {
                Button("Close") { dismiss() }
                    .buttonStyle(.vesper())
                Spacer()
                if approvingAll {
                    ProgressView().controlSize(.small)
                }
                Button("Approve All (\(proposals.count))", action: onApproveAll)
                    .buttonStyle(.vesper(.approve))
                    .disabled(approvingAll || !busyIds.isEmpty || proposals.isEmpty)
                    .keyboardShortcut(.defaultAction)
            }
            .padding(16)
        }
        .frame(minWidth: 500, idealWidth: 560, maxWidth: 640, minHeight: 340, idealHeight: 460)
        .background(p.background)
    }
}

// MARK: - Structured Location Helpers

private extension CalendarProposal {
    /// The named place (`location_title`) a persona attached to the proposal, if any.
    var chatLocationTitle: String? {
        let s = payload["location_title"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return s.isEmpty ? nil : s
    }

    /// Geocoded coordinates (`location_lat` / `location_lng`) when the proposal carries them.
    var chatLocationCoords: (lat: Double, lng: Double)? {
        guard let lat = payload["location_lat"]?.doubleValue,
              let lng = payload["location_lng"]?.doubleValue
        else { return nil }
        return (lat, lng)
    }

    /// "Place · address" when both are known and differ, otherwise whichever exists.
    func chatLocationLabel(fallback address: String?) -> String? {
        guard let title = chatLocationTitle else { return address }
        guard let address, !address.isEmpty, address != title else { return title }
        return "\(title) \u{00B7} \(address)"
    }
}
