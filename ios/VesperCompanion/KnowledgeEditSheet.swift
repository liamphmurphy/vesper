import SwiftUI
import UIKit
import VesperCore

/// Edits a page's markdown. The save carries the version the edit started from, so the server
/// refuses it when the page changed meanwhile; the text then stays here to copy before reloading.
struct KnowledgeEditSheet: View {
    let connection: CompanionConnectionManager
    let onSaved: (KnowledgePage) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var base: KnowledgePage
    @State private var text: String
    @State private var saving = false
    @State private var errorMessage: String?
    @State private var conflict = false
    @State private var notice: String?

    init(connection: CompanionConnectionManager, page: KnowledgePage, onSaved: @escaping (KnowledgePage) -> Void) {
        self.connection = connection
        self.onSaved = onSaved
        _base = State(initialValue: page)
        _text = State(initialValue: page.bodyMd ?? "")
    }

    private var changed: Bool { text != (base.bodyMd ?? "") }

    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                if let errorMessage {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(errorMessage)
                            .font(.callout)
                            .foregroundStyle(.red)
                        if conflict {
                            HStack {
                                Button("Copy My Text") { UIPasteboard.general.string = text }
                                Button("Load Latest", role: .destructive) { Task { await loadLatest() } }
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding()
                    .background(Color.red.opacity(0.08))
                }
                TextEditor(text: $text)
                    .font(.body.monospaced())
                    .autocorrectionDisabled()
                    .padding(.horizontal, 8)
            }
            .duskScreen()
            .navigationTitle(base.title)
            .navigationBarTitleDisplayMode(.inline)
            .interactiveDismissDisabled(changed)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    if saving {
                        ProgressView()
                    } else {
                        Button("Save") { Task { await save() } }
                            .disabled(!changed || connection.apiClient == nil)
                    }
                }
            }
            .alert(
                "Not Saved Directly",
                isPresented: Binding(get: { notice != nil }, set: { if !$0 { notice = nil } })
            ) {
                Button("OK") { dismiss() }
            } message: {
                Text(notice ?? "")
            }
        }
    }

    private func save() async {
        guard let client = connection.apiClient else { return }
        saving = true
        defer { saving = false }
        let input = KnowledgePageInput(bodyMd: text, baseVersionId: base.versionId.isEmpty ? nil : base.versionId)
        do {
            let saved = try await client.send(KnowledgeAPI.savePage(id: base.id, body: input))
            errorMessage = nil
            conflict = false
            onSaved(saved)
            switch CompanionKnowledgeLogic.Editing.result(sentBody: text, page: saved) {
            case .saved:
                dismiss()
            case .suggested:
                notice = "Your edit was kept as a suggestion. Review it in Needs You or in Vesper on desktop."
            case .notApplied:
                notice = "Vesper didn't apply this edit. Reload the page to see what it holds now."
            }
        } catch {
            conflict = CompanionKnowledgeLogic.Editing.isConflict(error)
            errorMessage = CompanionKnowledgeLogic.Editing.failureMessage(error)
        }
    }

    private func loadLatest() async {
        guard let client = connection.apiClient else { return }
        do {
            let latest = try await client.send(KnowledgeAPI.getPage(id: base.id))
            base = latest
            text = latest.bodyMd ?? ""
            errorMessage = nil
            conflict = false
            onSaved(latest)
        } catch {
            errorMessage = KnowledgeStore.message(error)
        }
    }
}

/// Files an Inbox capture into an existing folder or a new one.
struct KnowledgeFileCaptureSheet: View {
    let connection: CompanionConnectionManager
    let store: KnowledgeStore
    let page: KnowledgePage
    let onFiled: (KnowledgePage) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var newFolder = ""
    @State private var filing = false
    @State private var errorMessage: String?

    var body: some View {
        NavigationStack {
            List {
                if let errorMessage {
                    Text(errorMessage)
                        .foregroundStyle(.red)
                }
                Section("New Folder") {
                    HStack {
                        TextField("Folder path, like Projects/Ideas", text: $newFolder)
                            .textInputAutocapitalization(.words)
                            .autocorrectionDisabled()
                        Button("File") {
                            if let folder = ccCompKnowledgeFileFolder(raw: newFolder) {
                                Task { await file(into: folder) }
                            }
                        }
                        .disabled(ccCompKnowledgeFileFolder(raw: newFolder) == nil || filing)
                    }
                }
                let targets = CompanionKnowledgeLogic.Pages.fileTargets(store.pages)
                if !targets.isEmpty {
                    Section("Folders") {
                        ForEach(targets, id: \.self) { folder in
                            Button {
                                Task { await file(into: folder) }
                            } label: {
                                Label(folder, systemImage: "folder")
                            }
                            .disabled(filing)
                        }
                    }
                }
            }
            .duskScreen()
            .navigationTitle("File \u{201C}\(page.title)\u{201D}")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                if filing {
                    ToolbarItem(placement: .confirmationAction) { ProgressView() }
                }
            }
        }
    }

    private func file(into folder: String) async {
        guard let client = connection.apiClient else {
            errorMessage = APIError.unreachable.userMessage
            return
        }
        filing = true
        defer { filing = false }
        do {
            let filed = try await client.send(KnowledgeAPI.fileCapture(id: page.id, folder: folder))
            onFiled(filed)
            dismiss()
        } catch {
            errorMessage = KnowledgeStore.message(error)
        }
    }
}
