import SwiftUI
import VesperCore

// MARK: - Explorer Modal Sheets

struct KnowledgeCaptureSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss
    let controller: KnowledgeShellController

    @State private var text = ""
    @State private var submitting = false
    @State private var errorMessage: String?
    @FocusState private var focused: Bool

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 14) {
            Text("Quick capture")
                .vesperText(.heading, theme)
            HStack(spacing: 6) {
                Image(systemName: "tray")
                    .foregroundStyle(p.accent)
                Text("Goes to Inbox. File it later, or let a persona file it for you.")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
            }

            TextEditor(text: $text)
                .font(.system(size: theme.pointSize(.reading)))
                .focused($focused)
                .frame(minHeight: 110, maxHeight: 200)
                .padding(8)
                .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack {
                Button("Cancel") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                    .buttonStyle(.vesper())
                Spacer()
                Button(submitting ? "Capturing\u{2026}" : "Capture") {
                    submit()
                }
                .keyboardShortcut(.return, modifiers: .command)
                .buttonStyle(.vesper(.primary))
                .disabled(submitting || text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(20)
        .frame(width: 480)
        .background(p.background)
        .onAppear { focused = true }
    }

    private func submit() {
        guard let body = KnowledgeShellLogic.captureInput(from: text) else { return }
        submitting = true
        errorMessage = nil
        Task {
            defer { submitting = false }
            do {
                let created = try await context.store.mutate(
                    KnowledgeAPI.captureNote(body),
                    invalidating: KnowledgeAPI.invalidation
                )
                controller.reveal(folder: "Inbox")
                context.showToast(ToastItemModel(id: "knowledge.capture.\(created.id)", title: "Captured to Inbox", tone: .success))
                dismiss()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

struct KnowledgeNewFolderSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss
    let controller: KnowledgeShellController
    let parent: String

    @State private var name = ""
    @State private var submitting = false
    @State private var errorMessage: String?
    @FocusState private var focused: Bool

    var body: some View {
        let p = theme.palette
        let liveError = name.isEmpty ? nil : KnowledgeShellLogic.nameError(name)
        VStack(alignment: .leading, spacing: 14) {
            Text("New folder")
                .vesperText(.heading, theme)
            Text((parent.isEmpty ? "" : "In \(parent). ") + "Starts with an empty page, since folders hold pages.")
                .vesperText(.small, theme)
                .foregroundStyle(p.secondaryText)

            TextField("Folder name", text: $name)
                .textFieldStyle(.roundedBorder)
                .focused($focused)
                .onSubmit { submit() }

            if let msg = liveError ?? errorMessage {
                Text(msg)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack {
                Button("Cancel") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                    .buttonStyle(.vesper())
                Spacer()
                Button(submitting ? "Creating\u{2026}" : "Create folder") { submit() }
                    .buttonStyle(.vesper(.primary))
                    .disabled(submitting || KnowledgeShellLogic.nameError(name) != nil)
            }
        }
        .padding(20)
        .frame(width: 400)
        .background(p.background)
        .onAppear { focused = true }
    }

    private func submit() {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard KnowledgeShellLogic.nameError(trimmed) == nil else { return }
        submitting = true
        errorMessage = nil
        Task {
            defer { submitting = false }
            do {
                try await controller.createFolder(parent: parent, name: trimmed, in: context)
                dismiss()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

struct KnowledgeRenameSheet: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss
    let title: String
    let initialName: String
    let onCommit: (String) async throws -> Void

    @State private var name: String
    @State private var submitting = false
    @State private var errorMessage: String?
    @FocusState private var focused: Bool

    init(title: String, initialName: String, onCommit: @escaping (String) async throws -> Void) {
        self.title = title
        self.initialName = initialName
        self.onCommit = onCommit
        _name = State(initialValue: initialName)
    }

    var body: some View {
        let p = theme.palette
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let liveError = trimmed != initialName && !name.isEmpty ? KnowledgeShellLogic.nameError(trimmed) : nil
        VStack(alignment: .leading, spacing: 14) {
            Text(title)
                .vesperText(.heading, theme)

            TextField("Name", text: $name)
                .textFieldStyle(.roundedBorder)
                .focused($focused)
                .onSubmit { submit() }

            if let msg = liveError ?? errorMessage {
                Text(msg)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack {
                Button("Cancel") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                    .buttonStyle(.vesper())
                Spacer()
                Button(submitting ? "Renaming\u{2026}" : "Rename") { submit() }
                    .buttonStyle(.vesper(.primary))
                    .disabled(submitting || trimmed.isEmpty || KnowledgeShellLogic.nameError(trimmed) != nil)
            }
        }
        .padding(20)
        .frame(width: 400)
        .background(p.background)
        .onAppear { focused = true }
    }

    private func submit() {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed == initialName {
            dismiss()
            return
        }
        guard KnowledgeShellLogic.nameError(trimmed) == nil else { return }
        submitting = true
        errorMessage = nil
        Task {
            defer { submitting = false }
            do {
                try await onCommit(trimmed)
                dismiss()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

struct KnowledgeMoveSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss
    let controller: KnowledgeShellController
    let title: String
    let sourcePath: String
    let isFolder: Bool
    let onMove: (String) async throws -> Void

    @State private var filter = ""
    @State private var submitting = false
    @State private var errorMessage: String?
    @FocusState private var focused: Bool

    var body: some View {
        let p = theme.palette
        let tree = KnowledgeShellLogic.buildTree(from: controller.rows(in: context), prioritizeInbox: true)
        let folders = KnowledgeShellLogic.folderPaths(in: tree)
        let options: [String] = sourcePath.isEmpty
            ? ([""] + folders).filter { filter.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || $0.localizedCaseInsensitiveContains(filter) }
            : KnowledgeShellLogic.moveTargets(folders: folders, path: sourcePath, isFolder: isFolder, filter: filter)

        VStack(alignment: .leading, spacing: 12) {
            Text(title)
                .vesperText(.heading, theme)

            TextField("Find a folder\u{2026}", text: $filter)
                .textFieldStyle(.roundedBorder)
                .focused($focused)
                .onSubmit {
                    if let first = options.first { performMove(to: first) }
                }

            ScrollView {
                VStack(spacing: 2) {
                    ForEach(options, id: \.self) { folder in
                        Button {
                            performMove(to: folder)
                        } label: {
                            HStack(spacing: 8) {
                                Image(systemName: "folder")
                                    .foregroundStyle(p.secondaryText)
                                Text(folder.isEmpty ? "Knowledge (top level)" : folder)
                                    .vesperText(.body, theme)
                                    .foregroundStyle(p.text)
                                    .lineLimit(1)
                                Spacer()
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 6)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .disabled(submitting)
                    }
                    if options.isEmpty {
                        Text("No folder matches.")
                            .vesperText(.small, theme)
                            .foregroundStyle(p.tertiaryText)
                            .padding(.vertical, 16)
                    }
                }
            }
            .frame(height: 220)
            .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack {
                Spacer()
                Button("Cancel") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                    .buttonStyle(.vesper())
            }
        }
        .padding(20)
        .frame(width: 440)
        .background(p.background)
        .onAppear { focused = true }
    }

    private func performMove(to folder: String) {
        submitting = true
        errorMessage = nil
        Task {
            defer { submitting = false }
            do {
                try await onMove(folder)
                dismiss()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

struct KnowledgeDeleteSheet: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss
    let target: KnowledgeDeleteTarget
    let onDelete: () async throws -> Void

    @State private var submitting = false
    @State private var errorMessage: String?

    var body: some View {
        let p = theme.palette
        let titleText: String = switch target {
        case .page(let row): "Delete \u{201C}\(row.title)\u{201D}?"
        case .folder(_, let name, _): "Delete the folder \u{201C}\(name)\u{201D}?"
        case .attachment(let att): "Delete \u{201C}\(att.filename)\u{201D}?"
        case .base(let base): "Delete Base \u{201C}\(base.name)\u{201D}?"
        }
        let bodyText: String = switch target {
        case .page:
            "This deletes the page and its history. It can\u{2019}t be undone. Links to it stay as unresolved links."
        case .folder(_, _, let count):
            "This deletes the \(count == 1 ? "page" : "\(count) pages") in it, with their history. It can\u{2019}t be undone."
        case .attachment(let att):
            att.usageCount > 0
                ? "Used in \(att.usageCount) \(att.usageCount == 1 ? "doc" : "docs") \u{2014} deleting will make those inline embeds unavailable. It can\u{2019}t be undone."
                : "Not currently used in any doc (orphaned). This deletes the file permanently and can\u{2019}t be undone."
        case .base:
            "This deletes the saved Base view. Your underlying Knowledge pages are untouched."
        }
        let actionLabel: String = switch target {
        case .page: "Delete page"
        case .folder(_, _, let count): count == 1 ? "Delete folder" : "Delete \(count) pages"
        case .attachment: "Delete attachment"
        case .base: "Delete Base"
        }

        VStack(alignment: .leading, spacing: 14) {
            Text(titleText).vesperText(.heading, theme)
            Text(bodyText)
                .vesperText(.body, theme)
                .foregroundStyle(p.secondaryText)

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack {
                Button("Cancel") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                    .buttonStyle(.vesper())
                Spacer()
                Button(submitting ? "Deleting\u{2026}" : actionLabel) {
                    submitting = true
                    errorMessage = nil
                    Task {
                        defer { submitting = false }
                        do {
                            try await onDelete()
                            dismiss()
                        } catch {
                            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
                        }
                    }
                }
                .buttonStyle(.vesper(.danger))
                .disabled(submitting)
            }
        }
        .padding(20)
        .frame(width: 420)
        .background(p.background)
    }
}

struct KnowledgeBulkDeleteSheet: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss
    let itemCount: Int
    let affectedPageCount: Int
    let onDelete: () async throws -> Void

    @State private var submitting = false
    @State private var errorMessage: String?

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 14) {
            Text("Delete \(itemCount) selected items?")
                .vesperText(.heading, theme)
            Text("This deletes \(affectedPageCount) \(affectedPageCount == 1 ? "page" : "pages") and their history. It can\u{2019}t be undone.")
                .vesperText(.body, theme)
                .foregroundStyle(p.secondaryText)

            if let errorMessage {
                Text(errorMessage)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack {
                Button("Cancel") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                    .buttonStyle(.vesper())
                Spacer()
                Button(submitting ? "Deleting\u{2026}" : "Delete \(affectedPageCount) pages") {
                    submitting = true
                    errorMessage = nil
                    Task {
                        defer { submitting = false }
                        do {
                            try await onDelete()
                            dismiss()
                        } catch {
                            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
                        }
                    }
                }
                .buttonStyle(.vesper(.danger))
                .disabled(submitting)
            }
        }
        .padding(20)
        .frame(width: 420)
        .background(p.background)
    }
}
