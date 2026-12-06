import AppKit
import SwiftUI
import VesperCore

// MARK: - Inbox Filter

enum MailInboxFilter: String, CaseIterable, Sendable, Equatable, Identifiable {
    case all
    case unread
    case flagged
    case newsletters

    var id: String { rawValue }

    var label: String {
        switch self {
        case .all: return "All"
        case .unread: return "Unread"
        case .flagged: return "Flagged"
        case .newsletters: return "Newsletters"
        }
    }
}

// MARK: - Inbox Message List Pane

struct MailInboxListPane: View {
    @Environment(\.vesperTheme) private var theme

    let folderName: String
    let messages: [MailMessageItem]
    let selectedMessageId: String?
    let loading: Bool
    let syncing: Bool
    @Binding var searchQuery: String
    @Binding var filter: MailInboxFilter
    @Binding var folderInput: String
    @Binding var uidInput: String
    let loadingThread: Bool

    let onSelectMessage: (MailMessageItem) -> Void
    let onToggleRead: (MailMessageItem) -> Void
    let onToggleFlag: (MailMessageItem) -> Void
    let onArchive: (MailMessageItem) -> Void
    let onSnooze: (MailMessageItem) -> Void
    let onWaitForReply: (MailMessageItem) -> Void
    let onSyncNow: () -> Void
    let onOpenFolderUid: (String, Int) -> Void

    @State private var showManualOpener = false

    var body: some View {
        let p = theme.palette

        VStack(alignment: .leading, spacing: 0) {
            // Header + Search + Filters
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    Text(folderName)
                        .vesperText(.heading, theme)
                    Text("\(messages.count)")
                        .vesperText(.small, theme)
                        .monospacedDigit()
                        .foregroundStyle(p.tertiaryText)
                    Spacer()
                    Button {
                        showManualOpener.toggle()
                    } label: {
                        Image(systemName: "number.square")
                            .font(.system(size: 13))
                            .foregroundStyle(showManualOpener ? p.accent : p.secondaryText)
                    }
                    .buttonStyle(.plain)
                    .help("Open thread by Folder & UID")
                }

                // Live Search Bar
                HStack(spacing: 6) {
                    Image(systemName: "magnifyingglass")
                        .font(.system(size: 12))
                        .foregroundStyle(p.tertiaryText)
                    TextField("Search \(folderName)\u{2026}", text: $searchQuery)
                        .textFieldStyle(.plain)
                        .font(.system(size: theme.pointSize(.body)))
                    if !searchQuery.isEmpty {
                        Button {
                            searchQuery = ""
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .font(.system(size: 12))
                                .foregroundStyle(p.tertiaryText)
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border))

                // Filter Chips
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(MailInboxFilter.allCases) { chip in
                            let active = filter == chip
                            Button {
                                filter = chip
                            } label: {
                                Text(chip.label)
                                    .font(.system(size: theme.pointSize(.small), weight: active ? .semibold : .medium))
                                    .foregroundStyle(active ? theme.swiftUIColor("text-on-accent", fallback: .white) : p.secondaryText)
                                    .padding(.horizontal, 9)
                                    .padding(.vertical, 3)
                                    .background(active ? p.accent : p.surface, in: Capsule())
                                    .overlay(Capsule().stroke(active ? Color.clear : p.border))
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }

                if showManualOpener {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Open Thread by Folder & UID")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(p.secondaryText)
                        HStack(spacing: 6) {
                            TextField("Folder", text: $folderInput)
                                .textFieldStyle(.roundedBorder)
                            TextField("UID", text: $uidInput)
                                .textFieldStyle(.roundedBorder)
                                .frame(width: 70)
                            Button("Read") {
                                if let uid = Int(uidInput.trimmingCharacters(in: .whitespacesAndNewlines)), uid > 0 {
                                    let f = folderInput.trimmingCharacters(in: .whitespacesAndNewlines)
                                    onOpenFolderUid(f.isEmpty ? "INBOX" : f, uid)
                                }
                            }
                            .buttonStyle(.vesper(.primary))
                            .disabled(loadingThread || (Int(uidInput.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 0) <= 0)
                        }
                    }
                    .padding(8)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                }
            }
            .padding(12)
            .background(p.background)

            Divider().overlay(p.border)

            // Message List
            if loading && messages.isEmpty {
                VStack(spacing: 8) {
                    SkeletonBar(height: 58)
                    SkeletonBar(height: 58)
                    SkeletonBar(height: 58)
                }
                .padding(12)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            } else if messages.isEmpty {
                VStack(spacing: 10) {
                    Image(systemName: "tray")
                        .font(.system(size: 24))
                        .foregroundStyle(p.tertiaryText)
                    Text(searchQuery.isEmpty ? "No messages in \(folderName)" : "No matching messages")
                        .vesperText(.heading, theme)
                    Text(searchQuery.isEmpty
                         ? "Sync your mail account to populate the local inbox cache, or open a thread by UID."
                         : "Try clearing your search or switching filter chips.")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                        .multilineTextAlignment(.center)
                    Button {
                        onSyncNow()
                    } label: {
                        Label(syncing ? "Syncing\u{2026}" : "Sync Now", systemImage: "arrow.triangle.2.circlepath")
                    }
                    .buttonStyle(.vesper(.primary))
                    .disabled(syncing)
                }
                .padding(24)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 4) {
                            ForEach(messages) { msg in
                                MailMessageRow(
                                    message: msg,
                                    isSelected: selectedMessageId == msg.id,
                                    onSelect: { onSelectMessage(msg) },
                                    onToggleRead: { onToggleRead(msg) },
                                    onToggleFlag: { onToggleFlag(msg) },
                                    onArchive: { onArchive(msg) },
                                    onSnooze: { onSnooze(msg) },
                                    onWaitForReply: { onWaitForReply(msg) }
                                )
                                .id(msg.id)
                            }
                        }
                        .padding(8)
                    }
                    .onChange(of: selectedMessageId) { _, nextId in
                        if let nextId {
                            withAnimation(.easeOut(duration: 0.14)) {
                                proxy.scrollTo(nextId, anchor: .center)
                            }
                        }
                    }
                }
            }

            Divider().overlay(p.border)

            // Compact keyboard shortcut footer
            HStack(spacing: 8) {
                HStack(spacing: 3) {
                    KeyCap(key: "j")
                    KeyCap(key: "k")
                    Text("nav")
                }
                HStack(spacing: 3) {
                    KeyCap(key: "e")
                    Text("archive")
                }
                HStack(spacing: 3) {
                    KeyCap(key: "s")
                    Text("snooze")
                }
                HStack(spacing: 3) {
                    KeyCap(key: "w")
                    Text("wait")
                }
                Spacer()
            }
            .font(.system(size: 10))
            .foregroundStyle(p.tertiaryText)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(p.surface.opacity(0.6))
        }
    }
}

private struct MailMessageRow: View {
    @Environment(\.vesperTheme) private var theme

    let message: MailMessageItem
    let isSelected: Bool
    let onSelect: () -> Void
    let onToggleRead: () -> Void
    let onToggleFlag: () -> Void
    let onArchive: () -> Void
    let onSnooze: () -> Void
    let onWaitForReply: () -> Void

    @State private var hovering = false

    var body: some View {
        let p = theme.palette

        Button(action: onSelect) {
            VStack(alignment: .leading, spacing: 4) {
                // Row 1: Unread dot + Sender + Time/Hover actions
                HStack(spacing: 6) {
                    Circle()
                        .fill(message.seen ? Color.clear : p.accent)
                        .frame(width: 7, height: 7)

                    Text(message.senderDisplayName)
                        .font(.system(size: theme.pointSize(.body), weight: message.seen ? .medium : .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)

                    if message.hasAttachments {
                        Image(systemName: "paperclip")
                            .font(.system(size: 10))
                            .foregroundStyle(p.tertiaryText)
                    }

                    Spacer(minLength: 4)

                    if hovering {
                        HStack(spacing: 4) {
                            quickActionButton("archivebox", help: "Archive (e)", action: onArchive)
                            quickActionButton(message.seen ? "envelope.badge" : "envelope.open", help: "Toggle Read (u)", action: onToggleRead)
                            quickActionButton("clock", help: "Snooze (s)", action: onSnooze)
                            quickActionButton("hourglass", help: "Wait for Reply (w)", action: onWaitForReply)
                        }
                    } else {
                        Text(APIDate.shortAgo(message.dateUtc))
                            .font(.system(size: 11))
                            .monospacedDigit()
                            .foregroundStyle(p.tertiaryText)
                    }

                    Button(action: onToggleFlag) {
                        Image(systemName: message.flagged ? "star.fill" : "star")
                            .font(.system(size: 11))
                            .foregroundStyle(message.flagged ? Color.orange : p.tertiaryText)
                    }
                    .buttonStyle(.plain)
                    .help("Flag (f)")
                }

                // Row 2: Subject
                Text(message.subject.isEmpty ? "(No subject)" : message.subject)
                    .font(.system(size: theme.pointSize(.small) + 1, weight: message.seen ? .regular : .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                    .padding(.leading, 13)

                // Row 3: Snippet
                if !message.snippet.isEmpty {
                    Text(message.snippet)
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                        .padding(.leading, 13)
                }

                // Row 4: Badges (Followup, Snoozed, Newsletter)
                if message.activeFollowup != nil || message.snoozedUntil != nil || message.isNewsletter {
                    HStack(spacing: 5) {
                        if let f = message.activeFollowup {
                            TonePill(
                                label: f.isOverdue() ? "\(f.kindLabel) \u{00B7} Overdue" : f.kindLabel,
                                tone: f.isOverdue() ? "blocked" : (f.isWaitingFor ? "human" : "review")
                            )
                        } else if let snooze = message.snoozedUntil, !snooze.isEmpty {
                            TonePill(label: "Snoozed", tone: "review")
                        }
                        if message.isNewsletter {
                            TonePill(label: "Newsletter", tone: "neutral")
                        }
                    }
                    .padding(.leading, 13)
                    .padding(.top, 1)
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(isSelected ? p.selected : (hovering ? p.surface : Color.clear), in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(isSelected ? p.accent.opacity(0.6) : (hovering ? p.border : Color.clear)))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
    }

    private func quickActionButton(_ systemImage: String, help: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: systemImage)
                .font(.system(size: 11))
                .foregroundStyle(theme.palette.secondaryText)
                .frame(width: 20, height: 20)
                .background(theme.palette.background.opacity(0.8), in: RoundedRectangle(cornerRadius: 4))
        }
        .buttonStyle(.plain)
        .help(help)
    }
}

// MARK: - Waiting-For & Snooze Radar View

enum MailRadarTab: String, CaseIterable, Identifiable {
    case all
    case due
    case waitingFor
    case snoozed
    case replied

    var id: String { rawValue }

    var label: String {
        switch self {
        case .all: return "All"
        case .due: return "Due Now"
        case .waitingFor: return "Waiting For"
        case .snoozed: return "Snoozed"
        case .replied: return "Replied"
        }
    }
}

struct MailRadarView: View {
    @Environment(\.vesperTheme) private var theme

    let followups: [MailFollowup]
    let busyIds: Set<String>
    let onOpenThread: (MailFollowup) -> Void
    let onReschedule: (MailFollowup, Date) -> Void
    let onUpdateStatus: (MailFollowup, String) -> Void
    let onRefresh: () -> Void

    @State private var activeTab: MailRadarTab = .all

    private var filtered: [MailFollowup] {
        let now = Date()
        switch activeTab {
        case .all:
            return followups.filter { $0.status.lowercased() != "dismissed" }
        case .due:
            return followups.filter { $0.isOverdue(now: now) }
        case .waitingFor:
            return followups.filter { $0.isWaitingFor && ($0.status == "active" || $0.status == "due") }
        case .snoozed:
            return followups.filter { $0.isSnooze && ($0.status == "active" || $0.status == "due") }
        case .replied:
            return followups.filter { $0.status.lowercased() == "replied" }
        }
    }

    var body: some View {
        let p = theme.palette
        let dueCount = followups.filter { $0.isOverdue() }.count

        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 8) {
                        Text("Waiting-For & Snooze Radar")
                            .vesperText(.title, theme)
                        if dueCount > 0 {
                            TonePill(label: "\(dueCount) Due", tone: "blocked")
                        }
                    }
                    Text("Track replies you\u{2019}re waiting on and threads snoozed for later. Incoming replies auto-resolve Waiting-For items on sync.")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                }
                Spacer()
                Button {
                    onRefresh()
                } label: {
                    Label("Refresh", systemImage: "arrow.clockwise")
                }
                .buttonStyle(.vesper())
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)

            HStack(spacing: 8) {
                ForEach(MailRadarTab.allCases) { tab in
                    let active = activeTab == tab
                    Button {
                        activeTab = tab
                    } label: {
                        Text(tab.label)
                            .font(.system(size: theme.pointSize(.small), weight: active ? .semibold : .medium))
                            .foregroundStyle(active ? theme.swiftUIColor("text-on-accent", fallback: .white) : p.secondaryText)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 5)
                            .background(active ? p.accent : p.surface, in: Capsule())
                            .overlay(Capsule().stroke(active ? Color.clear : p.border))
                    }
                    .buttonStyle(.plain)
                }
                Spacer()
            }
            .padding(.horizontal, 20)
            .padding(.bottom, 12)

            Divider().overlay(p.border)

            if filtered.isEmpty {
                VStack(spacing: 10) {
                    Image(systemName: "clock.badge.checkmark")
                        .font(.system(size: 30))
                        .foregroundStyle(p.tertiaryText)
                    Text("All clear on your radar")
                        .vesperText(.heading, theme)
                    Text("Press s to Snooze or w to track Waiting-For on any message in your inbox.")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 10) {
                        ForEach(filtered) { item in
                            radarCard(item)
                        }
                    }
                    .padding(20)
                }
            }
        }
        .background(p.background)
    }

    private func radarCard(_ item: MailFollowup) -> some View {
        let p = theme.palette
        let overdue = item.isOverdue()
        let isBusy = busyIds.contains(item.id)
        let isOpen = item.status == "active" || item.status == "due"

        return VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .top, spacing: 10) {
                Image(systemName: item.isWaitingFor ? "hourglass" : "clock.arrow.circlepath")
                    .font(.system(size: 16))
                    .foregroundStyle(overdue ? theme.swiftUIColor("pill-blocked-fg", fallback: .red) : p.accent)
                    .frame(width: 24, height: 24)

                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 6) {
                        Text(item.subject.isEmpty ? "(No subject)" : item.subject)
                            .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                            .foregroundStyle(p.text)
                            .lineLimit(1)
                        TonePill(label: item.kindLabel, tone: item.isWaitingFor ? "human" : "review")
                        if overdue {
                            TonePill(label: "Overdue", tone: "blocked")
                        } else {
                            TonePill(label: item.statusLabel, tone: item.statusTone)
                        }
                    }

                    HStack(spacing: 10) {
                        if !item.displayCounterparty.isEmpty {
                            Label(item.displayCounterparty, systemImage: "person")
                                .vesperText(.small, theme)
                                .foregroundStyle(p.secondaryText)
                        }
                        if !item.dueAt.isEmpty {
                            Label("Due \(APIDate.timeline(item.dueAt))", systemImage: "calendar.badge.clock")
                                .vesperText(.small, theme)
                                .foregroundStyle(overdue ? theme.swiftUIColor("pill-blocked-fg", fallback: .red) : p.tertiaryText)
                        }
                    }

                    if !item.note.isEmpty {
                        Text(item.note)
                            .vesperText(.small, theme)
                            .foregroundStyle(p.secondaryText)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 5)
                            .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 6))
                    }
                }

                Spacer()

                HStack(spacing: 6) {
                    if item.imapUid > 0 {
                        Button {
                            onOpenThread(item)
                        } label: {
                            Label("Open Thread", systemImage: "envelope.open")
                        }
                        .buttonStyle(.vesper())
                    }

                    if isOpen {
                        Menu {
                            Button("+1 day") {
                                onReschedule(item, Calendar.current.date(byAdding: .day, value: 1, to: Date()) ?? Date().addingTimeInterval(86400))
                            }
                            Button("+3 days") {
                                onReschedule(item, Calendar.current.date(byAdding: .day, value: 3, to: Date()) ?? Date().addingTimeInterval(3 * 86400))
                            }
                            Button("Next week") {
                                onReschedule(item, Calendar.current.date(byAdding: .day, value: 7, to: Date()) ?? Date().addingTimeInterval(7 * 86400))
                            }
                        } label: {
                            Label("Reschedule", systemImage: "calendar")
                        }
                        .disabled(isBusy)

                        Button {
                            onUpdateStatus(item, "replied")
                        } label: {
                            Label("Mark Replied", systemImage: "checkmark")
                        }
                        .buttonStyle(.vesper(.approveOutline))
                        .disabled(isBusy)

                        Button {
                            onUpdateStatus(item, "dismissed")
                        } label: {
                            Text("Dismiss")
                        }
                        .buttonStyle(.vesper(.danger))
                        .disabled(isBusy)
                    }
                }
            }
        }
        .padding(14)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(overdue ? theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(0.4) : p.border)
        )
    }
}

// MARK: - Newsletter Digest View

struct MailNewslettersView: View {
    @Environment(\.vesperTheme) private var theme

    let digest: MailNewsletterDigest?
    let busySenders: Set<String>
    let onOpenMessage: (MailMessageItem) -> Void
    let onUnsubscribe: (MailNewsletterGroup) -> Void
    let onSetDecision: (String, String) -> Void
    let onRefresh: () -> Void

    @State private var confirmUnsubscribeGroup: MailNewsletterGroup?

    var body: some View {
        let p = theme.palette
        let groups = digest?.groups ?? []

        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Newsletter Digest")
                        .vesperText(.title, theme)
                    Text("\(digest?.totalSenders ?? 0) senders \u{00B7} \(digest?.totalMessages ?? 0) issues rolled up with RFC 8058 one-click unsubscribe.")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                }
                Spacer()
                Button {
                    onRefresh()
                } label: {
                    Label("Refresh", systemImage: "arrow.clockwise")
                }
                .buttonStyle(.vesper())
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)

            Divider().overlay(p.border)

            if groups.isEmpty {
                VStack(spacing: 10) {
                    Image(systemName: "newspaper")
                        .font(.system(size: 30))
                        .foregroundStyle(p.tertiaryText)
                    Text("No newsletters rolled up")
                        .vesperText(.heading, theme)
                    Text("Synced messages with List-Unsubscribe or List-Id headers appear here grouped by sender.")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 12) {
                        ForEach(groups) { group in
                            newsletterCard(group)
                        }
                    }
                    .padding(20)
                }
            }
        }
        .background(p.background)
        .alert(
            "Unsubscribe from \(confirmUnsubscribeGroup?.displayName ?? "sender")?",
            isPresented: Binding(
                get: { confirmUnsubscribeGroup != nil },
                set: { if !$0 { confirmUnsubscribeGroup = nil } }
            ),
            presenting: confirmUnsubscribeGroup
        ) { group in
            Button("Cancel", role: .cancel) {
                confirmUnsubscribeGroup = nil
            }
            Button("Unsubscribe Now", role: .destructive) {
                confirmUnsubscribeGroup = nil
                onUnsubscribe(group)
            }
        } message: { group in
            if group.oneClickSupported {
                Text("Vesper will send an RFC 8058 one-click HTTPS POST to \(group.listUnsubscribeUrl) and mark \(group.senderEmail) as unsubscribed.")
            } else {
                Text("Vesper will validate \(group.listUnsubscribeUrl) and record \(group.senderEmail) as unsubscribed.")
            }
        }
    }

    private func newsletterCard(_ group: MailNewsletterGroup) -> some View {
        let p = theme.palette
        let isBusy = busySenders.contains(group.senderEmail)

        return VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .top, spacing: 10) {
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(group.displayName)
                            .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                            .foregroundStyle(p.text)
                        TonePill(label: "\(group.messageCount) issue\(group.messageCount == 1 ? "" : "s")", tone: "neutral")
                        if group.unreadCount > 0 {
                            TonePill(label: "\(group.unreadCount) unread", tone: "review")
                        }
                        if group.oneClickSupported {
                            TonePill(label: "RFC 8058 1-Click", tone: "done")
                        }
                        if group.decision == "unsubscribed" {
                            TonePill(label: "Unsubscribed", tone: "blocked")
                        }
                    }
                    Text(group.senderEmail)
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                }

                Spacer()

                HStack(spacing: 6) {
                    if !group.listUnsubscribeUrl.isEmpty && group.decision != "unsubscribed" {
                        Button {
                            confirmUnsubscribeGroup = group
                        } label: {
                            Label(group.oneClickSupported ? "Unsubscribe (RFC 8058)" : "Unsubscribe", systemImage: "xmark.circle")
                        }
                        .buttonStyle(.vesper(.danger))
                        .disabled(isBusy)
                    }

                    Button {
                        onSetDecision(group.senderEmail, "allow")
                    } label: {
                        Text("Keep in Inbox")
                    }
                    .buttonStyle(.vesper())
                    .disabled(isBusy)

                    Button {
                        onSetDecision(group.senderEmail, "screen_out")
                    } label: {
                        Text("Screen Out")
                    }
                    .buttonStyle(.vesper(.danger))
                    .disabled(isBusy)
                }
            }

            if !group.messages.isEmpty {
                Divider().overlay(p.border)
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(group.messages.prefix(3)) { msg in
                        Button {
                            onOpenMessage(msg)
                        } label: {
                            HStack(spacing: 8) {
                                Circle()
                                    .fill(msg.seen ? Color.clear : p.accent)
                                    .frame(width: 6, height: 6)
                                Text(msg.subject.isEmpty ? "(No subject)" : msg.subject)
                                    .vesperText(.small, theme)
                                    .foregroundStyle(p.text)
                                    .lineLimit(1)
                                Spacer()
                                Text(APIDate.shortAgo(msg.dateUtc))
                                    .font(.system(size: 10))
                                    .foregroundStyle(p.tertiaryText)
                            }
                            .padding(.vertical, 3)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
        .padding(14)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
    }
}

// MARK: - Sender Screener View

struct MailScreenerView: View {
    @Environment(\.vesperTheme) private var theme

    let messages: [MailMessageItem]
    let decisions: [MailSenderDecision]
    let busySenders: Set<String>
    let onOpenMessage: (MailMessageItem) -> Void
    let onDecide: (String, String) -> Void
    let onRefresh: () -> Void

    private struct SenderCandidate: Identifiable {
        var id: String { email }
        var email: String
        var name: String
        var latestMessage: MailMessageItem
        var count: Int
    }

    private var candidates: [SenderCandidate] {
        var ordered: [SenderCandidate] = []
        var idxByEmail: [String: Int] = [:]
        for msg in messages {
            let key = msg.fromEmail.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            guard !key.isEmpty else { continue }
            if let idx = idxByEmail[key] {
                ordered[idx].count += 1
            } else {
                idxByEmail[key] = ordered.count
                ordered.append(SenderCandidate(
                    email: key,
                    name: msg.senderDisplayName,
                    latestMessage: msg,
                    count: 1
                ))
            }
        }
        return ordered
    }

    var body: some View {
        let p = theme.palette

        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Sender Screener")
                        .vesperText(.title, theme)
                    Text("First-time and unknown senders outside your Contacts. Decide once where their future mail belongs.")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                }
                Spacer()
                Button {
                    onRefresh()
                } label: {
                    Label("Refresh", systemImage: "arrow.clockwise")
                }
                .buttonStyle(.vesper())
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)

            Divider().overlay(p.border)

            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    if candidates.isEmpty {
                        VStack(spacing: 10) {
                            Image(systemName: "checkmark.shield")
                                .font(.system(size: 30))
                                .foregroundStyle(p.tertiaryText)
                            Text("No unknown senders waiting to be screened")
                                .vesperText(.heading, theme)
                            Text("Everyone in your recent inbox is already in Contacts or has a saved decision.")
                                .vesperText(.small, theme)
                                .foregroundStyle(p.secondaryText)
                        }
                        .padding(32)
                        .frame(maxWidth: .infinity)
                    } else {
                        LazyVStack(alignment: .leading, spacing: 10) {
                            ForEach(candidates) { cand in
                                screenerCard(cand)
                            }
                        }
                    }

                    if !decisions.isEmpty {
                        VStack(alignment: .leading, spacing: 8) {
                            Text("RECENT SENDER DECISIONS (\(decisions.count))")
                                .font(.system(size: 10, weight: .semibold, design: .monospaced))
                                .foregroundStyle(p.tertiaryText)

                            ForEach(decisions.prefix(20)) { dec in
                                HStack(spacing: 10) {
                                    Text(dec.senderEmail)
                                        .vesperText(.body, theme)
                                    TonePill(
                                        label: dec.decision.replacingOccurrences(of: "_", with: " ").capitalized,
                                        tone: decisionTone(dec.decision)
                                    )
                                    Spacer()
                                    if !dec.updatedAt.isEmpty {
                                        Text(APIDate.shortAgo(dec.updatedAt))
                                            .vesperText(.small, theme)
                                            .foregroundStyle(p.tertiaryText)
                                    }
                                }
                                .padding(.horizontal, 12)
                                .padding(.vertical, 7)
                                .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                            }
                        }
                    }
                }
                .padding(20)
            }
        }
        .background(p.background)
    }

    private func screenerCard(_ cand: SenderCandidate) -> some View {
        let p = theme.palette
        let isBusy = busySenders.contains(cand.email)

        return VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .top, spacing: 10) {
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(cand.name)
                            .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                            .foregroundStyle(p.text)
                        if cand.count > 1 {
                            TonePill(label: "\(cand.count) msgs", tone: "neutral")
                        }
                    }
                    Text(cand.email)
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                }

                Spacer()

                HStack(spacing: 6) {
                    Button {
                        onDecide(cand.email, "allow")
                    } label: {
                        Label("Allow into Inbox", systemImage: "checkmark.circle")
                    }
                    .buttonStyle(.vesper(.approve))
                    .disabled(isBusy)

                    Button {
                        onDecide(cand.email, "newsletter")
                    } label: {
                        Label("Move to Newsletters", systemImage: "bookmark")
                    }
                    .buttonStyle(.vesper())
                    .disabled(isBusy)

                    Button {
                        onDecide(cand.email, "screen_out")
                    } label: {
                        Label("Screen Out", systemImage: "nosign")
                    }
                    .buttonStyle(.vesper(.danger))
                    .disabled(isBusy)
                }
            }

            Button {
                onOpenMessage(cand.latestMessage)
            } label: {
                VStack(alignment: .leading, spacing: 2) {
                    Text(cand.latestMessage.subject.isEmpty ? "(No subject)" : cand.latestMessage.subject)
                        .font(.system(size: theme.pointSize(.body), weight: .medium))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                    if !cand.latestMessage.snippet.isEmpty {
                        Text(cand.latestMessage.snippet)
                            .vesperText(.small, theme)
                            .foregroundStyle(p.secondaryText)
                            .lineLimit(2)
                    }
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 6))
            }
            .buttonStyle(.plain)
        }
        .padding(14)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
    }

    private func decisionTone(_ decision: String) -> String {
        switch decision.lowercased() {
        case "allow": return "done"
        case "newsletter": return "review"
        case "screen_out", "unsubscribed": return "blocked"
        default: return "neutral"
        }
    }
}

// MARK: - Snooze / Waiting-For Sheet

struct MailFollowupSeed: Identifiable, Sendable, Equatable {
    var id: String { "\(kind):\(folder):\(imapUid):\(messageId)" }
    var kind: String // "snooze" | "waiting_for"
    var accountId: String?
    var folder: String
    var imapUid: Int
    var messageId: String
    var threadKey: String
    var subject: String
    var counterpartyEmail: String
    var counterpartyName: String
}

struct MailFollowupSheet: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let seed: MailFollowupSeed
    let onSubmit: (String, Date, String) -> Void

    @State private var kind: String
    @State private var dueDate: Date
    @State private var note = ""

    init(seed: MailFollowupSeed, onSubmit: @escaping (String, Date, String) -> Void) {
        self.seed = seed
        self.onSubmit = onSubmit
        _kind = State(initialValue: seed.kind)
        _dueDate = State(initialValue: Self.defaultDate(for: seed.kind))
    }

    var body: some View {
        let p = theme.palette
        let isSnooze = kind == "snooze"

        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Label(
                    isSnooze ? "Snooze Thread" : "Track Waiting-For Reply",
                    systemImage: isSnooze ? "clock.arrow.circlepath" : "hourglass"
                )
                .vesperText(.heading, theme)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }

            Picker("Mode", selection: $kind) {
                Text("Snooze").tag("snooze")
                Text("Waiting For Reply").tag("waiting_for")
            }
            .pickerStyle(.segmented)

            VStack(alignment: .leading, spacing: 3) {
                Text(seed.subject.isEmpty ? "(No subject)" : seed.subject)
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                if !seed.counterpartyEmail.isEmpty {
                    Text(seed.counterpartyName.isEmpty ? seed.counterpartyEmail : "\(seed.counterpartyName) <\(seed.counterpartyEmail)>")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                }
            }
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))

            VStack(alignment: .leading, spacing: 6) {
                Text("Quick Presets")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                HStack(spacing: 6) {
                    presetChip("Later today", date: Self.laterToday())
                    presetChip("Tomorrow 9am", date: Self.tomorrowNineAM())
                    presetChip("In 3 days", date: Self.inDays(3))
                    presetChip("Next Monday", date: Self.nextMondayNineAM())
                }
            }

            DatePicker("Remind at", selection: $dueDate, displayedComponents: [.date, .hourAndMinute])
                .datePickerStyle(.field)

            VStack(alignment: .leading, spacing: 4) {
                Text("Reminder Note (optional)")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                TextField("e.g. Follow up if no reply on Q4 proposal", text: $note)
                    .textFieldStyle(.roundedBorder)
            }

            HStack {
                Spacer()
                Button(isSnooze ? "Snooze Thread" : "Start Waiting-For") {
                    onSubmit(kind, dueDate, note.trimmingCharacters(in: .whitespacesAndNewlines))
                    dismiss()
                }
                .buttonStyle(.vesper(.primary))
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: 480)
        .background(p.background)
    }

    private func presetChip(_ label: String, date: Date) -> some View {
        Button {
            dueDate = date
        } label: {
            Text(label)
                .font(.system(size: theme.pointSize(.small), weight: .medium))
                .foregroundStyle(theme.palette.text)
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(theme.palette.surface, in: Capsule())
                .overlay(Capsule().stroke(theme.palette.border))
        }
        .buttonStyle(.plain)
    }

    private static func defaultDate(for kind: String) -> Date {
        kind == "snooze" ? tomorrowNineAM() : inDays(3)
    }

    private static func laterToday() -> Date {
        Date().addingTimeInterval(3 * 3600)
    }

    private static func tomorrowNineAM() -> Date {
        let cal = Calendar.current
        let tomorrow = cal.date(byAdding: .day, value: 1, to: Date()) ?? Date().addingTimeInterval(86400)
        return cal.date(bySettingHour: 9, minute: 0, second: 0, of: tomorrow) ?? tomorrow
    }

    private static func inDays(_ days: Int) -> Date {
        let cal = Calendar.current
        let target = cal.date(byAdding: .day, value: days, to: Date()) ?? Date().addingTimeInterval(Double(days) * 86400)
        return cal.date(bySettingHour: 9, minute: 0, second: 0, of: target) ?? target
    }

    private static func nextMondayNineAM() -> Date {
        let cal = Calendar.current
        let comps = DateComponents(hour: 9, minute: 0, weekday: 2)
        return cal.nextDate(after: Date(), matching: comps, matchingPolicy: .nextTime) ?? inDays(7)
    }
}

// MARK: - Multi-Account Add Account Sheet

struct MailAddAccountSheet: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let client: APIClient?
    let presets: [MailProviderPreset]
    let onCreated: (MailAccountSummary) -> Void

    @State private var selectedProviderId = "icloud"
    @State private var displayName = ""
    @State private var email = ""
    @State private var password = ""
    @State private var authMode = "password"
    @State private var imapHost = "imap.mail.me.com"
    @State private var imapPort = "993"
    @State private var smtpHost = "smtp.mail.me.com"
    @State private var smtpPort = "587"
    @State private var carddavUrl = "https://contacts.icloud.com/"
    @State private var isPrimary = false
    @State private var dryRun = true
    @State private var showServerFields = false
    @State private var saving = false
    @State private var errorMessage: String?

    private static let fallbackPresets: [MailProviderPreset] = [
        MailProviderPreset(
            id: "icloud",
            label: "iCloud Mail",
            imapHost: "imap.mail.me.com",
            imapPort: 993,
            smtpHost: "smtp.mail.me.com",
            smtpPort: 587,
            carddavUrl: "https://contacts.icloud.com/",
            authMode: "password",
            notes: "Use an Apple App-Specific Password from appleid.apple.com."
        ),
        MailProviderPreset(
            id: "fastmail",
            label: "Fastmail",
            imapHost: "imap.fastmail.com",
            imapPort: 993,
            smtpHost: "smtp.fastmail.com",
            smtpPort: 465,
            carddavUrl: "https://carddav.fastmail.com/",
            authMode: "password",
            notes: "Use a Fastmail App Password with Mail + Contacts access."
        ),
        MailProviderPreset(
            id: "gmail_oauth",
            label: "Gmail (OAuth2)",
            imapHost: "imap.gmail.com",
            imapPort: 993,
            smtpHost: "smtp.gmail.com",
            smtpPort: 587,
            carddavUrl: "",
            authMode: "oauth2",
            notes: "Uses SASL XOAUTH2 with an OAuth2 access token (or switch to password for a Gmail App Password)."
        ),
        MailProviderPreset(
            id: "jmap",
            label: "JMAP",
            imapHost: "imap.fastmail.com",
            imapPort: 993,
            smtpHost: "smtp.fastmail.com",
            smtpPort: 465,
            carddavUrl: "",
            authMode: "password",
            notes: "Connects via IMAP/SMTP bridge endpoints alongside JMAP-compatible providers."
        ),
        MailProviderPreset(
            id: "imap",
            label: "Custom IMAP",
            imapHost: "",
            imapPort: 993,
            smtpHost: "",
            smtpPort: 587,
            carddavUrl: "",
            authMode: "password",
            notes: "Specify your provider\u{2019}s IMAP and SMTP hostnames and ports."
        ),
    ]

    private var effectivePresets: [MailProviderPreset] {
        presets.isEmpty ? Self.fallbackPresets : presets
    }

    private var activePreset: MailProviderPreset? {
        effectivePresets.first { $0.id == selectedProviderId }
    }

    var body: some View {
        let p = theme.palette

        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Connect Mail Account")
                    .vesperText(.heading, theme)
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(.vesper())
                    .keyboardShortcut(.cancelAction)
            }

            // Provider Preset Cards
            VStack(alignment: .leading, spacing: 6) {
                Text("Provider Preset")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)

                LazyVGrid(columns: [GridItem(.adaptive(minimum: 112), spacing: 8)], spacing: 8) {
                    ForEach(effectivePresets) { preset in
                        let selected = selectedProviderId == preset.id
                        Button {
                            applyPreset(preset)
                        } label: {
                            VStack(alignment: .leading, spacing: 3) {
                                Text(preset.label)
                                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                    .foregroundStyle(selected ? p.accent : p.text)
                                    .lineLimit(1)
                                Text(preset.authMode == "oauth2" ? "OAuth2" : "IMAP / SMTP")
                                    .font(.system(size: 10))
                                    .foregroundStyle(p.tertiaryText)
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 8)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(selected ? p.selected : p.surface, in: RoundedRectangle(cornerRadius: 8))
                            .overlay(RoundedRectangle(cornerRadius: 8).stroke(selected ? p.accent : p.border))
                        }
                        .buttonStyle(.plain)
                    }
                }

                if let notes = activePreset?.notes, !notes.isEmpty {
                    Text(notes)
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            VStack(alignment: .leading, spacing: 8) {
                formRow("Label") {
                    TextField("Work, Personal, etc. (optional)", text: $displayName)
                        .textFieldStyle(.roundedBorder)
                }
                formRow("Email") {
                    TextField("you@example.com", text: $email)
                        .textFieldStyle(.roundedBorder)
                }
                formRow(authMode == "oauth2" ? "Access Token" : "App Password") {
                    SecureField(
                        authMode == "oauth2" ? "OAuth2 bearer token" : "App-specific password",
                        text: $password
                    )
                    .textFieldStyle(.roundedBorder)
                }
                formRow("Auth Mode") {
                    Picker("", selection: $authMode) {
                        Text("Password / App Password").tag("password")
                        Text("OAuth2 (XOAUTH2)").tag("oauth2")
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                }
            }

            DisclosureGroup("Server Settings (IMAP / SMTP / CardDAV)", isExpanded: $showServerFields) {
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 8) {
                        TextField("IMAP Host", text: $imapHost)
                            .textFieldStyle(.roundedBorder)
                        TextField("Port", text: $imapPort)
                            .textFieldStyle(.roundedBorder)
                            .frame(width: 72)
                    }
                    HStack(spacing: 8) {
                        TextField("SMTP Host", text: $smtpHost)
                            .textFieldStyle(.roundedBorder)
                        TextField("Port", text: $smtpPort)
                            .textFieldStyle(.roundedBorder)
                            .frame(width: 72)
                    }
                    TextField("CardDAV URL (optional)", text: $carddavUrl)
                        .textFieldStyle(.roundedBorder)
                }
                .padding(.top, 6)
            }
            .vesperText(.small, theme)

            HStack(spacing: 16) {
                Toggle("Set as Primary", isOn: $isPrimary)
                Toggle("Start in Dry-Run", isOn: $dryRun)
            }
            .vesperText(.small, theme)

            HStack {
                Text("Credentials are encrypted at rest (AES-256-GCM).")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.tertiaryText)
                Spacer()
                Button(saving ? "Connecting\u{2026}" : "Connect Account") {
                    Task { await submit() }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(
                    saving
                        || email.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                        || password.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                )
            }
        }
        .padding(20)
        .frame(width: 540)
        .background(p.background)
        .onAppear {
            if let first = effectivePresets.first(where: { $0.id == selectedProviderId }) ?? effectivePresets.first {
                applyPreset(first)
            }
        }
    }

    private func formRow<Content: View>(_ label: String, @ViewBuilder content: () -> Content) -> some View {
        HStack(spacing: 10) {
            Text(label)
                .vesperText(.small, theme)
                .foregroundStyle(theme.palette.secondaryText)
                .frame(width: 88, alignment: .trailing)
            content()
        }
    }

    private func applyPreset(_ preset: MailProviderPreset) {
        selectedProviderId = preset.id
        authMode = preset.authMode
        imapHost = preset.imapHost
        imapPort = String(preset.imapPort)
        smtpHost = preset.smtpHost
        smtpPort = String(preset.smtpPort)
        carddavUrl = preset.carddavUrl
        if preset.id == "imap" {
            showServerFields = true
        }
    }

    private func submit() async {
        guard let client else {
            errorMessage = "Not connected to Vesper server."
            return
        }
        saving = true
        errorMessage = nil
        defer { saving = false }

        let input = MailCreateAccountInput(
            displayName: displayName.trimmingCharacters(in: .whitespacesAndNewlines),
            provider: selectedProviderId,
            authMode: authMode,
            isPrimary: isPrimary,
            enabled: true,
            dryRun: dryRun,
            email: email.trimmingCharacters(in: .whitespacesAndNewlines),
            password: password.trimmingCharacters(in: .whitespacesAndNewlines),
            imapHost: imapHost.trimmingCharacters(in: .whitespacesAndNewlines),
            imapPort: Int(imapPort) ?? 993,
            smtpHost: smtpHost.trimmingCharacters(in: .whitespacesAndNewlines),
            smtpPort: Int(smtpPort) ?? 587,
            carddavUrl: carddavUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        )

        do {
            let created = try await client.send(MailClientAPI.createAccount(input))
            onCreated(created)
            dismiss()
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}
