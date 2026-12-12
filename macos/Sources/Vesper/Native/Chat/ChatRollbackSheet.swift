import SwiftUI
import VesperCore

struct ChatRollbackTarget: Identifiable, Equatable {
    let id = UUID()
    let chatId: String
    let turnArg: String?
}

private struct ChatRollbackActionKey: EnvironmentKey {
    static let defaultValue: (@MainActor () -> Void)? = nil
}

extension EnvironmentValues {
    var chatRollbackAction: (@MainActor () -> Void)? {
        get { self[ChatRollbackActionKey.self] }
        set { self[ChatRollbackActionKey.self] = newValue }
    }
}

struct ChatRollbackPresenter: ViewModifier {
    let chatId: String?
    @Binding var target: ChatRollbackTarget?

    func body(content: Content) -> some View {
        let openAction: (@MainActor () -> Void)? = {
            guard let id = chatId else { return nil }
            let binding = $target
            return { @MainActor in
                binding.wrappedValue = ChatRollbackTarget(chatId: id, turnArg: nil)
            }
        }()
        return content
            .environment(\.chatRollbackAction, openAction)
            .sheet(item: $target) { item in
                ChatRollbackSheet(chatId: item.chatId, initialTurnArg: item.turnArg)
            }
    }
}

struct ChatRollbackSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let chatId: String
    let initialTurnArg: String?

    @State private var checkpoints: [ApiTurnCheckpoint] = []
    @State private var selectedId: String?
    @State private var preview: ApiRollbackPreview?
    @State private var selectedPaths: Set<String> = []
    @State private var loading = false
    @State private var rollingBack = false
    @State private var errorMessage: String?
    @State private var patchCopied = false

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Label("Pre-Turn Rollback", systemImage: "arrow.uturn.backward.circle.fill")
                    .font(.headline)
                Spacer()
                Button("Close") { dismiss() }
                    .keyboardShortcut(.cancelAction)
            }

            if loading && checkpoints.isEmpty {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Loading pre-turn checkpoints…")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity, minHeight: 140)
            } else if checkpoints.isEmpty {
                VStack(spacing: 8) {
                    Image(systemName: "clock.arrow.circlepath")
                        .font(.system(size: 26))
                        .foregroundStyle(.secondary)
                    Text("No mutating turn checkpoints captured in this chat yet.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                    Text("Checkpoints are taken lazily right before the first mutating tool call (git write-tree or ≤100 MB folder snapshot + Knowledge versions).")
                        .font(.caption)
                        .foregroundStyle(.tertiary)
                        .multilineTextAlignment(.center)
                }
                .frame(maxWidth: .infinity, minHeight: 160)
                .padding(.horizontal, 16)
            } else {
                Picker("Checkpoint", selection: Binding(
                    get: { selectedId ?? checkpoints.first?.id ?? "" },
                    set: { next in
                        selectedId = next
                        Task { await loadPreview(for: next) }
                    }
                )) {
                    ForEach(checkpoints, id: \.id) { cp in
                        Text("Turn \(cp.turnIndex) · \(kindLabel(cp.kind))\(cp.rolledBackAt != nil ? " (rolled back)" : "")")
                            .tag(cp.id)
                    }
                }

                if let cp = checkpoints.first(where: { $0.id == selectedId }) ?? checkpoints.first {
                    HStack(spacing: 8) {
                        Text(kindLabel(cp.kind))
                            .font(.caption.weight(.semibold))
                            .padding(.horizontal, 7)
                            .padding(.vertical, 2)
                            .background(Color.accentColor.opacity(0.15), in: Capsule())
                        if let sha = cp.gitTreeSha, !sha.isEmpty {
                            Text("tree \(String(sha.prefix(10)))")
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                        }
                        if !cp.knowledgePageIds.isEmpty {
                            Text("\(cp.knowledgePageIds.count) Knowledge page\(cp.knowledgePageIds.count == 1 ? "" : "s")")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                    }

                    if let reason = cp.fallbackReason, !reason.isEmpty {
                        Label(reason, systemImage: "info.circle")
                            .font(.caption)
                            .foregroundStyle(.orange)
                    }
                }

                if let preview {
                    if preview.files.isEmpty {
                        Text("Working tree matches this checkpoint — no file changes to revert.")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                            .padding(.vertical, 12)
                    } else {
                        VStack(alignment: .leading, spacing: 6) {
                            Text("Files to restore (\(selectedPaths.count)/\(preview.files.count))")
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(.secondary)
                            ScrollView {
                                VStack(alignment: .leading, spacing: 6) {
                                    ForEach(preview.files, id: \.path) { file in
                                        HStack(spacing: 8) {
                                            Toggle("", isOn: Binding(
                                                get: { selectedPaths.contains(file.path) },
                                                set: { checked in
                                                    if checked { selectedPaths.insert(file.path) }
                                                    else { selectedPaths.remove(file.path) }
                                                }
                                            ))
                                            .labelsHidden()
                                            Text(file.status)
                                                .font(.caption.weight(.bold).monospaced())
                                                .foregroundStyle(file.status == "D" ? .red : .secondary)
                                                .frame(width: 18)
                                            Text(file.path)
                                                .font(.callout.monospaced())
                                                .lineLimit(1)
                                            Spacer()
                                            if file.conflicted {
                                                Text("Edited after turn")
                                                    .font(.caption2.weight(.semibold))
                                                    .foregroundStyle(.orange)
                                                    .padding(.horizontal, 6)
                                                    .padding(.vertical, 2)
                                                    .background(Color.orange.opacity(0.15), in: Capsule())
                                            }
                                        }
                                        .padding(.horizontal, 8)
                                        .padding(.vertical, 4)
                                        .background(p.background, in: RoundedRectangle(cornerRadius: 6))
                                    }
                                }
                            }
                            .frame(maxHeight: 220)
                        }
                    }
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.caption)
                    .foregroundStyle(.red)
            }

            HStack(spacing: 8) {
                if let patch = preview?.patch, !patch.isEmpty {
                    Button(patchCopied ? "Copied .patch" : "Export .patch") {
                        context.copyToClipboard(patch)
                        patchCopied = true
                    }
                }
                Spacer()
                Button(rollingBack ? "Rolling back…" : "Roll Back Selected") {
                    Task { await executeRollback() }
                }
                .buttonStyle(.borderedProminent)
                .tint(.orange)
                .disabled(rollingBack || selectedId == nil || (preview != nil && !preview!.files.isEmpty && selectedPaths.isEmpty))
            }
        }
        .padding(20)
        .frame(width: 540)
        .task { await loadCheckpoints() }
    }

    private func kindLabel(_ kind: String) -> String {
        switch kind {
        case "git_tree": return "Git Tree (zero stash)"
        case "folder_snapshot": return "Folder Snapshot (≤100 MB)"
        default: return "Knowledge Only"
        }
    }

    private func loadCheckpoints() async {
        guard let client = context.store.client else { return }
        loading = true
        defer { loading = false }
        errorMessage = nil
        do {
            checkpoints = try await apiTurnCheckpointsList(config: client.rustSessionConfig, transport: client.asRustTransport(), chatId: chatId)
            if let arg = initialTurnArg, let turnNum = Int64(arg),
               let match = checkpoints.first(where: { $0.turnIndex == turnNum }) {
                selectedId = match.id
            } else {
                selectedId = checkpoints.first?.id
            }
            if let id = selectedId {
                await loadPreview(for: id)
            }
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func loadPreview(for id: String) async {
        guard let client = context.store.client else { return }
        errorMessage = nil
        patchCopied = false
        do {
            let loaded = try await apiTurnCheckpointsPreview(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id)
            preview = loaded
            selectedPaths = Set(loaded.files.filter(\.defaultSelected).map(\.path))
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func executeRollback() async {
        guard let client = context.store.client, let id = selectedId else { return }
        rollingBack = true
        defer { rollingBack = false }
        errorMessage = nil
        do {
            _ = try await apiTurnCheckpointsExecuteRollback(config: client.rustSessionConfig, transport: client.asRustTransport(), id: id, selectedFiles: Array(selectedPaths).sorted())
            context.showToast(ToastItemModel(id: "chat.rollback.done", title: "Rolled back to pre-turn checkpoint"))
            dismiss()
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}
