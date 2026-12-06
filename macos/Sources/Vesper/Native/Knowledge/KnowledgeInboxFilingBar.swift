import SwiftUI
import VesperCore

/// Compact banner shown at the top of Knowledge pages inside `Inbox/` so captures can be
/// filed into a folder or merged into an existing page without leaving the page.
struct KnowledgeInboxFilingBar: View {
    private enum Mode { case file, merge }

    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let page: KnowledgePage

    @State private var mode: Mode?
    @State private var inputText = ""
    @State private var busy = false
    @State private var errorMessage: String?

    private var mergeMatches: [KnowledgePageRow] {
        guard mode == .merge else { return [] }
        let trimmed = inputText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.count > 1 else { return [] }
        let req = KnowledgeAPI.listPages(q: trimmed, limit: 6)
        return (context.store.entry(req).data?.rows ?? []).filter { $0.id != page.id }
    }

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                Image(systemName: "tray")
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(p.accent)

                Text("Inbox capture")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(p.text)

                if let mode {
                    TextField(
                        mode == .file ? "Folder, e.g. Campaign/NPCs" : "Page to add it to",
                        text: $inputText
                    )
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: 12))
                    .frame(maxWidth: 280)
                    .disabled(busy)
                    .onSubmit {
                        if mode == .file {
                            let folder = KnowledgeInboxLogic.sanitizedFolder(inputText)
                            if !folder.isEmpty {
                                submitFile(folder: folder, merge: nil)
                            }
                        }
                    }
                    .onChange(of: inputText) { _, next in
                        if mode == .merge {
                            let trimmed = next.trimmingCharacters(in: .whitespacesAndNewlines)
                            if trimmed.count > 1 {
                                context.store.load(KnowledgeAPI.listPages(q: trimmed, limit: 6))
                            }
                        }
                    }

                    if mode == .file {
                        Button("File") {
                            let folder = KnowledgeInboxLogic.sanitizedFolder(inputText)
                            if !folder.isEmpty {
                                submitFile(folder: folder, merge: nil)
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.small)
                        .disabled(busy || KnowledgeInboxLogic.sanitizedFolder(inputText).isEmpty)
                    }

                    Button("Cancel") {
                        self.mode = nil
                        inputText = ""
                        errorMessage = nil
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(busy)

                    Spacer(minLength: 0)
                } else {
                    Spacer(minLength: 0)

                    Button("File into\u{2026}") {
                        mode = .file
                        inputText = ""
                        errorMessage = nil
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)

                    Button("Merge into\u{2026}") {
                        mode = .merge
                        inputText = ""
                        errorMessage = nil
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
            }

            if mode == .merge, !mergeMatches.isEmpty {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(mergeMatches) { target in
                        Button {
                            submitFile(folder: nil, merge: target.id)
                        } label: {
                            HStack(spacing: 8) {
                                Text(target.title)
                                    .font(.system(size: 12, weight: .medium))
                                    .foregroundStyle(p.text)
                                    .lineLimit(1)
                                let parentPath = target.path.split(separator: "/").dropLast().joined(separator: "/")
                                if !parentPath.isEmpty {
                                    Text(parentPath)
                                        .font(.system(size: 11))
                                        .foregroundStyle(p.tertiaryText)
                                        .lineLimit(1)
                                }
                                Spacer(minLength: 0)
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 4)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .disabled(busy)
                    }
                }
                .padding(4)
                .background(p.background, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border))
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: 11))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
        .background(p.surface)
    }

    private func submitFile(folder: String?, merge: String?) {
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                let filed = try await context.store.mutate(
                    KnowledgeAPI.fileCapture(id: page.id, folder: folder, merge: merge),
                    invalidating: KnowledgeAPI.invalidation
                )
                mode = nil
                inputText = ""
                context.navigate(KnowledgeShellLogic.pageHref(id: filed.id, title: filed.title), replace: true)
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}
