import AppKit
import SwiftUI
import VesperCore

/// Native macOS sheet for mounting and managing live two-way local Markdown / Obsidian folder syncs.
struct KnowledgeFolderSyncSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    @State private var localPath = ""
    @State private var knowledgePrefix = ""
    @State private var direction = "bidirectional"
    @State private var conflictPolicy = "keep_both"
    @State private var showMountForm = false
    @State private var creating = false
    @State private var syncingIds: Set<String> = []
    @State private var resolvingConflictIds: Set<String> = []
    @State private var expandedConflictSyncIds: Set<String> = []
    @State private var conflictsBySyncId: [String: [ApiFolderSyncConflict]] = [:]
    @State private var loadingConflictsSyncIds: Set<String> = []
    @State private var confirmUnlinkSync: KnowledgeFolderSync?
    @State private var bannerMessage: String?
    @State private var bannerIsError = false

    private static let listRequest = FolderSyncAPI.list()

    var body: some View {
        let p = theme.palette
        let entry = context.store.entry(Self.listRequest)
        let syncs = entry.data?.syncs ?? []
        let activeCount = syncs.filter(\.enabled).count
        let totalFiles = syncs.reduce(0) { $0 + $1.filesSynced }
        let totalConflicts = syncs.reduce(0) { $0 + $1.openConflicts }

        VStack(alignment: .leading, spacing: 0) {
            headerBar(
                p: p,
                activeCount: activeCount,
                totalFiles: totalFiles,
                totalConflicts: totalConflicts,
                hasSyncs: !syncs.isEmpty
            )

            Divider().overlay(p.border)

            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    if let bannerMessage {
                        statusBanner(message: bannerMessage, isError: bannerIsError, p: p)
                    }

                    if showMountForm || syncs.isEmpty {
                        mountFolderCard(p: p, collapsible: !syncs.isEmpty)
                    }

                    if entry.data == nil && entry.isFetching {
                        HStack(spacing: 8) {
                            ProgressView().controlSize(.small)
                            Text("Loading mounted folders\u{2026}")
                                .font(.system(size: theme.pointSize(.small)))
                                .foregroundStyle(p.secondaryText)
                        }
                        .padding(16)
                    } else if syncs.isEmpty {
                        emptyInfoStrip(p: p)
                    } else {
                        VStack(alignment: .leading, spacing: 10) {
                            HStack {
                                Text("MOUNTED FOLDERS")
                                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                    .foregroundStyle(p.tertiaryText)
                                Spacer()
                                Text("\(syncs.count) \(syncs.count == 1 ? "folder" : "folders")")
                                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                    .foregroundStyle(p.tertiaryText)
                            }
                            ForEach(syncs) { sync in
                                syncCard(sync, p: p)
                            }
                        }
                    }
                }
                .padding(20)
            }

            Divider().overlay(p.border)

            HStack(spacing: 10) {
                HStack(spacing: 5) {
                    Image(systemName: "bolt.horizontal.circle")
                        .font(.system(size: 11))
                        .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                    Text("macOS FSEvents watches mounted folders live; edits in Neovim or Obsidian sync automatically.")
                        .font(.system(size: theme.pointSize(.micro) + 1))
                        .foregroundStyle(p.tertiaryText)
                }
                Spacer()
                Button("Done") { dismiss() }
                    .buttonStyle(.borderedProminent)
                    .keyboardShortcut(.cancelAction)
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 12)
        }
        .frame(width: 740, height: 600)
        .background(p.background)
        .task {
            await reloadSyncs()
        }
        .alert(
            "Unlink \u{201C}\(confirmUnlinkSync?.folderName ?? "folder")\u{201D}?",
            isPresented: Binding(
                get: { confirmUnlinkSync != nil },
                set: { if !$0 { confirmUnlinkSync = nil } }
            )
        ) {
            Button("Cancel", role: .cancel) { confirmUnlinkSync = nil }
            Button("Unlink Folder", role: .destructive) {
                if let target = confirmUnlinkSync {
                    confirmUnlinkSync = nil
                    unlinkSync(target)
                }
            }
        } message: {
            Text("Stops syncing between \(confirmUnlinkSync?.displayPath ?? "") and Knowledge. Your local files on disk and your Vesper Knowledge pages are both preserved.")
        }
    }

    // MARK: - Header

    private func headerBar(
        p: NativePalette,
        activeCount: Int,
        totalFiles: Int,
        totalConflicts: Int,
        hasSyncs: Bool
    ) -> some View {
        HStack(alignment: .center, spacing: 12) {
            ZStack {
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(theme.swiftUIColor("accent-soft", fallback: p.selected))
                    .frame(width: 38, height: 38)
                Image(systemName: "arrow.triangle.2.circlepath.doc.on.clipboard")
                    .font(.system(size: 16, weight: .semibold))
                    .foregroundStyle(p.accent)
            }

            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 8) {
                    Text("Live Folder Sync")
                        .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                        .foregroundStyle(p.text)

                    if activeCount > 0 {
                        HStack(spacing: 4) {
                            Circle()
                                .fill(theme.swiftUIColor("state-done", fallback: .green))
                                .frame(width: 6, height: 6)
                            Text("\(activeCount) Live")
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                        }
                        .padding(.horizontal, 7)
                        .padding(.vertical, 2)
                        .background(
                            theme.swiftUIColor("state-done", fallback: .green).opacity(0.12),
                            in: Capsule()
                        )
                    }

                    if totalFiles > 0 {
                        Text("\(totalFiles) \(totalFiles == 1 ? "file" : "files")")
                            .font(.system(size: theme.pointSize(.micro), weight: .medium, design: .monospaced))
                            .foregroundStyle(p.secondaryText)
                            .padding(.horizontal, 7)
                            .padding(.vertical, 2)
                            .background(p.surface, in: Capsule())
                            .overlay(Capsule().stroke(p.border))
                    }

                    if totalConflicts > 0 {
                        HStack(spacing: 4) {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .font(.system(size: 9))
                            Text("\(totalConflicts) \(totalConflicts == 1 ? "conflict" : "conflicts")")
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        }
                        .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                        .padding(.horizontal, 7)
                        .padding(.vertical, 2)
                        .background(
                            theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.14)),
                            in: Capsule()
                        )
                    }
                }
                Text("Mount a local Obsidian vault or Markdown docs tree into Knowledge with 3-way conflict protection.")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
            }

            Spacer()

            if hasSyncs && !showMountForm {
                Button {
                    withAnimation(.easeOut(duration: 0.16)) {
                        showMountForm = true
                    }
                } label: {
                    Label("Mount Folder", systemImage: "folder.badge.plus")
                }
                .buttonStyle(.vesper(.primary))
            }
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 14)
    }

    // MARK: - Mount Form Card

    private func mountFolderCard(p: NativePalette, collapsible: Bool) -> some View {
        let previewPrefix = knowledgePrefix.trimmingCharacters(in: .whitespacesAndNewlines)
        let targetDisplay = previewPrefix.isEmpty ? "Knowledge (root)" : "Knowledge/\(previewPrefix)"
        let sourceDisplay = localPath.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? "~/path/to/vault"
            : abbreviateHome(localPath.trimmingCharacters(in: .whitespacesAndNewlines))

        return VStack(alignment: .leading, spacing: 14) {
            HStack {
                Label("Mount a Local Folder", systemImage: "folder.badge.plus")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer()
                if collapsible {
                    Button {
                        withAnimation(.easeOut(duration: 0.14)) {
                            showMountForm = false
                        }
                    } label: {
                        Image(systemName: "xmark")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(p.tertiaryText)
                    }
                    .buttonStyle(.plain)
                }
            }

            // Local directory picker row
            VStack(alignment: .leading, spacing: 5) {
                Text("Local folder on disk")
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                HStack(spacing: 8) {
                    TextField("/Users/you/Notes or Obsidian Vault", text: $localPath)
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    Button {
                        chooseFolder()
                    } label: {
                        Label("Choose\u{2026}", systemImage: "folder")
                    }
                    .buttonStyle(.vesper())
                }
            }

            // Knowledge subtree prefix row
            VStack(alignment: .leading, spacing: 5) {
                HStack {
                    Text("Knowledge folder prefix")
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                    Spacer()
                    Text("Leave blank to sync into Knowledge root")
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.tertiaryText)
                }
                TextField("e.g. Obsidian or Engineering/Docs", text: $knowledgePrefix)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: theme.pointSize(.small)))

                // Live mapping preview pill
                HStack(spacing: 6) {
                    Text(sourceDisplay)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Image(systemName: directionArrowIcon(direction))
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(p.accent)
                    Text(targetDisplay)
                        .font(.system(size: theme.pointSize(.micro), weight: .medium, design: .monospaced))
                        .foregroundStyle(p.accent)
                        .lineLimit(1)
                }
                .padding(.horizontal, 9)
                .padding(.vertical, 5)
                .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 6))
            }

            HStack(alignment: .top, spacing: 14) {
                VStack(alignment: .leading, spacing: 5) {
                    Text("Sync direction")
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                    Picker("Direction", selection: $direction) {
                        Text("Two-Way").tag("bidirectional")
                        Text("Disk \u{2192} Vesper").tag("pull_only")
                        Text("Vesper \u{2192} Disk").tag("push_only")
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .controlSize(.small)
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                VStack(alignment: .leading, spacing: 5) {
                    Text("When both sides change")
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                    Picker("Conflict policy", selection: $conflictPolicy) {
                        Text("Keep both").tag("keep_both")
                        Text("Local wins").tag("local_wins")
                        Text("Vesper wins").tag("vesper_wins")
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .controlSize(.small)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }

            HStack {
                Text("Preserves YAML frontmatter, tags, and [[wikilinks]]; skips hidden folders (.git, .obsidian).")
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
                Spacer()
                Button {
                    mountFolder()
                } label: {
                    if creating {
                        HStack(spacing: 6) {
                            ProgressView().controlSize(.mini)
                            Text("Mounting & Syncing\u{2026}")
                        }
                    } else {
                        Label("Mount & Sync", systemImage: "arrow.triangle.2.circlepath")
                    }
                }
                .buttonStyle(.vesper(.primary))
                .disabled(creating || localPath.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(16)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(p.border))
    }

    // MARK: - Sync Card & Conflict Queue

    private func syncCard(_ sync: KnowledgeFolderSync, p: NativePalette) -> some View {
        let isSyncing = syncingIds.contains(sync.id)
        let isExpanded = expandedConflictSyncIds.contains(sync.id)
        let openConflicts = conflictsBySyncId[sync.id] ?? []
        let isHealthy = sync.enabled && sync.lastError.isEmpty && sync.openConflicts == 0
        let statusColor: Color = {
            if !sync.enabled { return p.tertiaryText }
            if !sync.lastError.isEmpty { return theme.swiftUIColor("pill-blocked-fg", fallback: .red) }
            if sync.openConflicts > 0 { return theme.swiftUIColor("pill-human-fg", fallback: .orange) }
            return theme.swiftUIColor("state-done", fallback: .green)
        }()
        let targetSubtree = sync.knowledgePrefix.isEmpty ? "Knowledge root" : "Knowledge/\(sync.knowledgePrefix)"

        return VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .top, spacing: 12) {
                ZStack(alignment: .bottomTrailing) {
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(theme.swiftUIColor("surface-sunken", fallback: p.background))
                        .frame(width: 34, height: 34)
                        .overlay(
                            Image(systemName: "folder.fill")
                                .font(.system(size: 14))
                                .foregroundStyle(sync.enabled ? p.accent : p.tertiaryText)
                        )
                    Circle()
                        .fill(statusColor)
                        .frame(width: 9, height: 9)
                        .overlay(Circle().stroke(p.surface, lineWidth: 1.5))
                        .offset(x: 2, y: 2)
                }

                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 6) {
                        Text(sync.folderName)
                            .font(.system(size: theme.pointSize(.body), weight: .semibold))
                            .foregroundStyle(p.text)
                            .lineLimit(1)
                        TonePill(label: sync.directionLabel, tone: sync.enabled ? "accent" : "neutral")
                        TonePill(label: sync.policyLabel, tone: "neutral")
                        if isHealthy {
                            TonePill(label: "Live", tone: "done")
                        } else if !sync.enabled {
                            TonePill(label: "Paused", tone: "neutral")
                        }
                    }

                    HStack(spacing: 6) {
                        Text(sync.displayPath)
                            .font(.system(size: theme.pointSize(.micro) + 1, design: .monospaced))
                            .foregroundStyle(p.secondaryText)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        Image(systemName: directionArrowIcon(sync.direction))
                            .font(.system(size: 9.5, weight: .semibold))
                            .foregroundStyle(p.tertiaryText)
                        Text(targetSubtree)
                            .font(.system(size: theme.pointSize(.micro) + 1, weight: .medium, design: .monospaced))
                            .foregroundStyle(p.accent)
                            .lineLimit(1)
                    }

                    HStack(spacing: 10) {
                        Text("\(sync.filesSynced) \(sync.filesSynced == 1 ? "file" : "files") tracked")
                            .font(.system(size: theme.pointSize(.micro)))
                            .foregroundStyle(p.tertiaryText)
                        if let lastSyncedAt = sync.lastSyncedAt, !lastSyncedAt.isEmpty {
                            Text("\u{00B7} Synced \(APIDate.shortAgo(lastSyncedAt))")
                                .font(.system(size: theme.pointSize(.micro)))
                                .foregroundStyle(p.tertiaryText)
                        } else {
                            Text("\u{00B7} Never synced")
                                .font(.system(size: theme.pointSize(.micro)))
                                .foregroundStyle(p.tertiaryText)
                        }
                    }
                }

                Spacer(minLength: 8)

                HStack(spacing: 6) {
                    Toggle(
                        "",
                        isOn: Binding(
                            get: { sync.enabled },
                            set: { next in updateSync(sync, enabled: next) }
                        )
                    )
                    .toggleStyle(.switch)
                    .labelsHidden()
                    .controlSize(.small)
                    .help(sync.enabled ? "Pause live sync" : "Resume live sync")

                    Button {
                        syncNow(sync)
                    } label: {
                        HStack(spacing: 4) {
                            if isSyncing {
                                ProgressView().controlSize(.mini)
                            } else {
                                Image(systemName: "arrow.clockwise")
                                    .font(.system(size: 11, weight: .semibold))
                            }
                            Text(isSyncing ? "Syncing" : "Sync")
                        }
                    }
                    .buttonStyle(.vesper())
                    .disabled(isSyncing || !sync.enabled)

                    Menu {
                        Button {
                            NSWorkspace.shared.selectFile(nil, inFileViewerRootedAtPath: sync.localPath)
                        } label: {
                            Label("Reveal in Finder", systemImage: "folder")
                        }
                        Divider()
                        Menu("Direction") {
                            directionMenuOption(sync: sync, value: "bidirectional", label: "Two-Way")
                            directionMenuOption(sync: sync, value: "pull_only", label: "Disk \u{2192} Vesper")
                            directionMenuOption(sync: sync, value: "push_only", label: "Vesper \u{2192} Disk")
                        }
                        Menu("Conflict Policy") {
                            policyMenuOption(sync: sync, value: "keep_both", label: "Keep both (backup + queue)")
                            policyMenuOption(sync: sync, value: "local_wins", label: "Local wins")
                            policyMenuOption(sync: sync, value: "vesper_wins", label: "Vesper wins")
                        }
                        Divider()
                        Button(role: .destructive) {
                            confirmUnlinkSync = sync
                        } label: {
                            Label("Unlink Folder\u{2026}", systemImage: "link.badge.minus")
                        }
                    } label: {
                        Image(systemName: "ellipsis.circle")
                            .font(.system(size: 14))
                            .foregroundStyle(p.secondaryText)
                            .frame(width: 24, height: 24)
                    }
                    .menuStyle(.borderlessButton)
                    .menuIndicator(.hidden)
                    .frame(width: 24)
                }
            }

            if !sync.lastError.isEmpty {
                HStack(spacing: 6) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .font(.system(size: 11))
                    Text(sync.lastError)
                        .font(.system(size: theme.pointSize(.small)))
                        .lineLimit(3)
                }
                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(
                    theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.10)),
                    in: RoundedRectangle(cornerRadius: 7)
                )
            }

            if sync.openConflicts > 0 || !openConflicts.isEmpty {
                let conflictCount = max(sync.openConflicts, openConflicts.count)
                let amberFg = theme.swiftUIColor("pill-human-fg", fallback: .orange)
                let amberBg = theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.10))

                VStack(alignment: .leading, spacing: 8) {
                    Button {
                        toggleConflicts(for: sync.id)
                    } label: {
                        HStack(spacing: 6) {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .font(.system(size: 11))
                                .foregroundStyle(amberFg)
                            Text("\(conflictCount) \(conflictCount == 1 ? "file conflict needs" : "file conflicts need") review")
                                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                .foregroundStyle(amberFg)
                            Spacer()
                            if loadingConflictsSyncIds.contains(sync.id) {
                                ProgressView().controlSize(.mini)
                            }
                            Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
                                .font(.system(size: 10, weight: .semibold))
                                .foregroundStyle(amberFg)
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)

                    if isExpanded {
                        if openConflicts.isEmpty && !loadingConflictsSyncIds.contains(sync.id) {
                            Text("All conflicts resolved.")
                                .font(.system(size: theme.pointSize(.small)))
                                .foregroundStyle(p.secondaryText)
                        } else {
                            VStack(spacing: 6) {
                                ForEach(openConflicts, id: \.id) { conflict in
                                    conflictRow(conflict, sync: sync, p: p)
                                }
                            }
                        }
                    }
                }
                .padding(10)
                .background(amberBg, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(amberFg.opacity(0.32)))
            }
        }
        .padding(14)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(p.border))
    }

    private func conflictRow(_ conflict: ApiFolderSyncConflict, sync: KnowledgeFolderSync, p: NativePalette) -> some View {
        let busy = resolvingConflictIds.contains(conflict.id)
        return HStack(alignment: .center, spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(conflict.relPath)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                if !conflict.conflictPath.isEmpty {
                    Text("Local copy backed up at \(conflict.conflictPath)")
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
            Spacer(minLength: 6)
            Text("Review both copies before dismissing.")
                .font(.caption)
            Button("Dismiss") {
                resolveConflict(conflict, syncId: sync.id, resolution: "dismiss")
            }
            .buttonStyle(.plain)
            .font(.system(size: theme.pointSize(.micro), weight: .medium))
            .foregroundStyle(p.secondaryText)
            .disabled(busy)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border))
    }

    private func emptyInfoStrip(p: NativePalette) -> some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: "info.circle")
                .font(.system(size: 14))
                .foregroundStyle(p.accent)
            VStack(alignment: .leading, spacing: 3) {
                Text("How two-way sync stays safe")
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                Text("Vesper tracks 3-way SHA-256 watermarks per file. If you edit the same note both on disk and in Vesper before a sync completes, your Mac saves the local copy as a .vesper-conflict file next to the original and Vesper queues the conflict here for review. Dismiss it once you have compared both copies.")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
            }
        }
        .padding(12)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
    }

    private func statusBanner(message: String, isError: Bool, p: NativePalette) -> some View {
        let fg = isError
            ? theme.swiftUIColor("pill-blocked-fg", fallback: .red)
            : theme.swiftUIColor("state-done", fallback: .green)
        let bg = isError
            ? theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.10))
            : fg.opacity(0.12)
        return HStack(spacing: 8) {
            Image(systemName: isError ? "exclamationmark.triangle.fill" : "checkmark.circle.fill")
                .font(.system(size: 12))
                .foregroundStyle(fg)
            Text(message)
                .font(.system(size: theme.pointSize(.small), weight: .medium))
                .foregroundStyle(fg)
            Spacer()
            Button {
                bannerMessage = nil
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(fg.opacity(0.75))
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(bg, in: RoundedRectangle(cornerRadius: 8))
    }

    private func directionMenuOption(sync: KnowledgeFolderSync, value: String, label: String) -> some View {
        Button {
            updateSync(sync, direction: value)
        } label: {
            if sync.direction == value {
                Label(label, systemImage: "checkmark")
            } else {
                Text(label)
            }
        }
    }

    private func policyMenuOption(sync: KnowledgeFolderSync, value: String, label: String) -> some View {
        Button {
            updateSync(sync, conflictPolicy: value)
        } label: {
            if sync.conflictPolicy == value {
                Label(label, systemImage: "checkmark")
            } else {
                Text(label)
            }
        }
    }

    // MARK: - Actions

    private func chooseFolder() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        panel.prompt = "Select Folder"
        panel.message = "Choose a local folder or Obsidian vault to sync two-way with Knowledge."
        if panel.runModal() == .OK, let url = panel.url {
            localPath = url.path
            if knowledgePrefix.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                knowledgePrefix = url.lastPathComponent
            }
        }
    }

    private func reloadSyncs() async {
        _ = await context.store.refetch(Self.listRequest)
        let syncs = context.store.entry(Self.listRequest).data?.syncs ?? []
        context.window()?.app.system.folderSyncWatcher.reconcile(syncs: syncs)
        for sync in syncs where sync.openConflicts > 0 {
            expandedConflictSyncIds.insert(sync.id)
            await loadConflicts(for: sync.id)
        }
    }

    private func mountFolder() {
        let cleanPath = localPath.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !creating else { return }
        guard FolderSyncWatcher.validRoot(cleanPath) else {
            bannerIsError = true
            bannerMessage = "Choose a readable local subfolder without symbolic links."
            return
        }
        guard let client = context.store.client else { return }
        let cleanPrefix = knowledgePrefix.trimmingCharacters(in: .whitespacesAndNewlines)
        creating = true
        bannerMessage = nil
        Task {
            defer { creating = false }
            do {
                let res = try await apiFolderSyncCreate(
                    config: client.rustSessionConfig,
                    transport: client.asRustTransport(),
                    body: ApiCreateFolderSyncBody(
                        localPath: cleanPath,
                        knowledgePrefix: cleanPrefix,
                        direction: direction,
                        conflictPolicy: conflictPolicy,
                        enabled: true
                    )
                )
                context.store.invalidate(KnowledgeAPI.invalidation)
                guard res.sync.localPath == cleanPath, context.store.client === client else { return }
                context.window()?.app.system.folderSyncWatcher.approve(id: res.sync.id, path: cleanPath)
                localPath = ""
                knowledgePrefix = ""
                showMountForm = false
                let folderName = peSyncFolderName(localPath: res.sync.localPath)
                if let report = res.report {
                    bannerIsError = false
                    bannerMessage = "Mounted \(folderName) — pulled \(report.pulled), pushed \(report.pushed), \(report.conflicts) conflicts."
                } else {
                    bannerIsError = false
                    bannerMessage = "Mounted \(folderName)."
                }
                await reloadSyncs()
            } catch {
                bannerIsError = true
                bannerMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func syncNow(_ sync: KnowledgeFolderSync) {
        guard let watcher = context.window()?.app.system.folderSyncWatcher,
              !syncingIds.contains(sync.id) else { return }
        if !watcher.watches(id: sync.id, path: sync.localPath) {
            let panel = NSOpenPanel()
            panel.canChooseFiles = false
            panel.canChooseDirectories = true
            panel.message = "Confirm the folder for this Mac by choosing \(sync.localPath)."
            guard panel.runModal() == .OK, panel.url?.path == sync.localPath,
                  FolderSyncWatcher.validRoot(sync.localPath) else { return }
            watcher.approve(id: sync.id, path: sync.localPath)
            Task { await reloadSyncs() }
            return
        }
        syncingIds.insert(sync.id)
        bannerMessage = nil
        Task {
            defer { syncingIds.remove(sync.id) }
            do {
                try await watcher.syncNow(id: sync.id)
                bannerIsError = false
                bannerMessage = "\(sync.folderName) synced."
                await reloadSyncs()
            } catch {
                bannerIsError = true
                bannerMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func updateSync(
        _ sync: KnowledgeFolderSync,
        direction: String? = nil,
        conflictPolicy: String? = nil,
        enabled: Bool? = nil
    ) {
        guard let client = context.store.client else { return }
        bannerMessage = nil
        Task {
            do {
                _ = try await apiFolderSyncUpdate(
                    config: client.rustSessionConfig,
                    transport: client.asRustTransport(),
                    id: sync.id,
                    body: ApiUpdateFolderSyncBody(
                        knowledgePrefix: nil,
                        direction: direction,
                        conflictPolicy: conflictPolicy,
                        enabled: enabled
                    )
                )
                await reloadSyncs()
            } catch {
                bannerIsError = true
                bannerMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func unlinkSync(_ sync: KnowledgeFolderSync) {
        guard let client = context.store.client else { return }
        bannerMessage = nil
        Task {
            do {
                try await apiFolderSyncDelete(
                    config: client.rustSessionConfig,
                    transport: client.asRustTransport(),
                    id: sync.id
                )
                context.window()?.app.system.folderSyncWatcher.forget(id: sync.id)
                conflictsBySyncId.removeValue(forKey: sync.id)
                expandedConflictSyncIds.remove(sync.id)
                bannerIsError = false
                bannerMessage = "Unlinked \(sync.folderName). Local files and Knowledge pages were preserved."
                await reloadSyncs()
            } catch {
                bannerIsError = true
                bannerMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func toggleConflicts(for syncId: String) {
        if expandedConflictSyncIds.contains(syncId) {
            expandedConflictSyncIds.remove(syncId)
        } else {
            expandedConflictSyncIds.insert(syncId)
            Task { await loadConflicts(for: syncId) }
        }
    }

    private func loadConflicts(for syncId: String) async {
        guard let client = context.store.client else { return }
        loadingConflictsSyncIds.insert(syncId)
        defer { loadingConflictsSyncIds.remove(syncId) }
        do {
            let res = try await apiFolderSyncConflicts(
                config: client.rustSessionConfig,
                transport: client.asRustTransport(),
                syncId: syncId,
                status: "open"
            )
            conflictsBySyncId[syncId] = res.conflicts
        } catch {
            bannerIsError = true
            bannerMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func resolveConflict(_ conflict: ApiFolderSyncConflict, syncId: String, resolution: String) {
        guard let client = context.store.client else { return }
        resolvingConflictIds.insert(conflict.id)
        bannerMessage = nil
        Task {
            defer { resolvingConflictIds.remove(conflict.id) }
            do {
                _ = try await apiFolderSyncResolveConflict(
                    config: client.rustSessionConfig,
                    transport: client.asRustTransport(),
                    conflictId: conflict.id,
                    resolution: resolution
                )
                context.store.invalidate(KnowledgeAPI.invalidation)
                conflictsBySyncId[syncId]?.removeAll { $0.id == conflict.id }
                bannerIsError = false
                let verb = resolution == "use_local" ? "Kept local version" : (resolution == "use_vesper" ? "Kept Vesper version" : "Dismissed conflict")
                bannerMessage = "\(verb) for \(conflict.relPath)."
                await reloadSyncs()
            } catch {
                bannerIsError = true
                bannerMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func directionArrowIcon(_ dir: String) -> String {
        switch dir {
        case "pull_only": return "arrow.right"
        case "push_only": return "arrow.left"
        default: return "arrow.left.arrow.right"
        }
    }

    private func abbreviateHome(_ path: String) -> String {
        let home = NSHomeDirectory()
        if !home.isEmpty && path.hasPrefix(home) {
            return "~" + path.dropFirst(home.count)
        }
        return path
    }
}
