import SwiftUI
import UniformTypeIdentifiers
import VesperCore

// MARK: - Obsidian Vault Import Sheet

struct KnowledgeImportSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss
    let controller: KnowledgeShellController

    @State private var jobId: String?
    @State private var job: KnowledgeImportJob?
    @State private var selectedURL: URL?
    @State private var selectedByteCount: Int64 = 0
    @State private var folder = "Imported"
    @State private var pickerOpen = false
    @State private var dropTargeted = false
    @State private var uploadError: String?
    @State private var actionError: String?
    @State private var isUploading = false
    @State private var isActing = false
    @State private var filter: KnowledgeImportFilter = .all
    @State private var policy: KnowledgeImportPolicy = .keepBoth

    var body: some View {
        let p = theme.palette
        let step = KnowledgeShellLogic.importStep(for: job)

        VStack(spacing: 0) {
            HStack {
                Text("Import an Obsidian vault")
                    .vesperText(.heading, theme)
                Spacer()
                Button("Close") { dismiss() }
                    .buttonStyle(.vesper())
            }
            .padding(16)

            Divider().overlay(p.border)

            stepHeader(step: step)
                .padding(.horizontal, 18)
                .padding(.vertical, 12)

            Divider().overlay(p.border)

            if let job {
                jobBody(job: job)
            } else {
                uploadBody
            }
        }
        .frame(width: 720, height: 560)
        .background(p.background)
        .fileImporter(isPresented: $pickerOpen, allowedContentTypes: [.zip], allowsMultipleSelection: false) { result in
            switch result {
            case .failure(let err):
                uploadError = err.localizedDescription
            case .success(let urls):
                if let url = urls.first {
                    acceptSelectedURL(url)
                }
            }
        }
        .task(id: "\(jobId ?? "")|\(job?.state ?? "")") {
            guard let id = jobId, let client = context.store.client else { return }
            if job == nil {
                job = try? await client.send(KnowledgeAPI.getImport(id: id))
            }
            while KnowledgeShellLogic.isImportPolling(job) && !Task.isCancelled {
                try? await Task.sleep(for: .seconds(1))
                guard !Task.isCancelled else { return }
                if let next = try? await client.send(KnowledgeAPI.getImport(id: id)) {
                    job = next
                    if next.state == "done" || next.state == "undone" {
                        context.store.invalidate(KnowledgeAPI.invalidation)
                        controller.refreshAll(in: context)
                    }
                }
            }
        }
    }

    private func stepHeader(step: KnowledgeImportStep) -> some View {
        let p = theme.palette
        let labels = ["Upload", "Review", "Import"]
        let stepIndex = KnowledgeImportStep.allCases.firstIndex(of: step) ?? 0
        return HStack(spacing: 12) {
            ForEach(Array(labels.enumerated()), id: \.offset) { idx, label in
                HStack(spacing: 6) {
                    let done = idx < stepIndex
                    let current = idx == stepIndex
                    ZStack {
                        Circle()
                            .fill(done ? theme.swiftUIColor("state-done", fallback: .green) : (current ? p.accent : p.surface))
                            .frame(width: 22, height: 22)
                        if done {
                            Image(systemName: "checkmark")
                                .font(.system(size: 10, weight: .bold))
                                .foregroundStyle(.white)
                        } else {
                            Text("\(idx + 1)")
                                .font(.system(size: 11, weight: .bold))
                                .foregroundStyle(current ? theme.swiftUIColor("text-on-accent", fallback: .white) : p.tertiaryText)
                        }
                    }
                    .overlay(Circle().stroke(done || current ? .clear : p.border))

                    Text(label)
                        .font(.system(size: theme.pointSize(.body), weight: current || done ? .semibold : .regular))
                        .foregroundStyle(current || done ? p.text : p.tertiaryText)
                }
                if idx < 2 {
                    Rectangle()
                        .fill(p.border)
                        .frame(height: 1)
                }
            }
        }
    }

    private var uploadBody: some View {
        let p = theme.palette
        let tooBig = selectedByteCount > KnowledgeShellLogic.importMaxBytes
        return VStack(alignment: .leading, spacing: 16) {
            Button {
                pickerOpen = true
            } label: {
                VStack(spacing: 8) {
                    Image(systemName: "square.and.arrow.up")
                        .font(.system(size: 26))
                        .foregroundStyle(p.accent)
                    Text(selectedURL?.lastPathComponent ?? "Drop a zipped vault here or choose a .zip file")
                        .vesperText(.heading, theme)
                        .foregroundStyle(p.text)
                    Text(selectedURL != nil
                         ? knShellFormatByteCount(bytes: selectedByteCount)
                         : ".zip up to 2 GB \u{00B7} .obsidian settings and .trash are ignored")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                }
                .frame(maxWidth: .infinity)
                .frame(height: 200)
                .background(
                    dropTargeted ? theme.swiftUIColor("accent-soft", fallback: p.selected) : theme.swiftUIColor("surface-sunken", fallback: p.surface),
                    in: RoundedRectangle(cornerRadius: 12)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 12)
                        .strokeBorder(dropTargeted ? p.accent : p.border, style: StrokeStyle(lineWidth: 1.5, dash: [6, 4]))
                )
            }
            .buttonStyle(.plain)
            .onDrop(of: [.fileURL], isTargeted: $dropTargeted) { providers in
                Task {
                    for provider in providers {
                        if let raw = try? await provider.loadItem(forTypeIdentifier: UTType.fileURL.identifier) as? Data,
                           let url = URL(dataRepresentation: raw, relativeTo: nil) {
                            acceptSelectedURL(url)
                            break
                        }
                    }
                }
                return true
            }

            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Import into")
                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                        .foregroundStyle(p.secondaryText)
                    TextField("Imported", text: $folder)
                        .textFieldStyle(.roundedBorder)
                        .frame(width: 240)
                }
                Spacer()
                Button(isUploading ? "Uploading\u{2026}" : "Prepare dry run") {
                    startUpload()
                }
                .buttonStyle(.vesper(.primary))
                .disabled(selectedURL == nil || tooBig || isUploading)
            }

            if tooBig {
                Text("That archive is larger than 2 GB.")
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            } else if let uploadError {
                Text(uploadError)
                    .vesperText(.small, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            Spacer()
            Text("Nothing is written until you review the dry run and confirm.")
                .vesperText(.small, theme)
                .foregroundStyle(p.tertiaryText)
        }
        .padding(20)
    }

    @ViewBuilder
    private func jobBody(job: KnowledgeImportJob) -> some View {
        let p = theme.palette
        if job.state == "queued" || job.state == "scanning" {
            VStack(alignment: .leading, spacing: 12) {
                Text("Scanning the archive\u{2026}")
                    .vesperText(.heading, theme)
                ProgressView()
                Text("Checking files and resolving wikilinks. Nothing has been written.")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                Spacer()
            }
            .padding(20)
            .frame(maxWidth: .infinity, alignment: .leading)
        } else if job.state == "failed" {
            VStack(alignment: .leading, spacing: 14) {
                Text(job.error ?? "The import failed.")
                    .vesperText(.body, theme)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                Text("Archives with paths outside the vault or unsafe compression are refused. Nothing was written.")
                    .vesperText(.small, theme)
                    .foregroundStyle(p.secondaryText)
                HStack {
                    Button("Choose another file") {
                        self.jobId = nil
                        self.job = nil
                    }
                    .buttonStyle(.vesper(.primary))
                    Button("Close") { dismiss() }
                        .buttonStyle(.vesper())
                }
                Spacer()
            }
            .padding(20)
            .frame(maxWidth: .infinity, alignment: .leading)
        } else if job.state == "queued_commit" || job.state == "importing" {
            let total = job.plan?.entries.count ?? 0
            VStack(alignment: .leading, spacing: 12) {
                Text("Importing\u{2026}")
                    .vesperText(.heading, theme)
                if total > 0 {
                    ProgressView(value: Double(job.filesDone), total: Double(total))
                    Text("\(job.filesDone) of \(total) files")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                } else {
                    ProgressView()
                }
                Spacer()
            }
            .padding(20)
            .frame(maxWidth: .infinity, alignment: .leading)
        } else if job.state == "done" || job.state == "undone" {
            let summary = knShellImportReportSummary(report: job.report)
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    HStack(spacing: 10) {
                        Image(systemName: job.state == "done" ? "checkmark.circle.fill" : "arrow.uturn.backward.circle")
                            .font(.system(size: 24))
                            .foregroundStyle(job.state == "done" ? theme.swiftUIColor("state-done", fallback: .green) : p.secondaryText)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(job.state == "done" ? "Imported \(summary.createdOrUpdated) files" : "This import was undone")
                                .vesperText(.heading, theme)
                            Text("Into \(job.folder.isEmpty ? "top level" : job.folder)/")
                                .vesperText(.small, theme)
                                .foregroundStyle(p.secondaryText)
                        }
                    }

                    if job.state == "done" {
                        VStack(alignment: .leading, spacing: 4) {
                            if summary.unchanged > 0 {
                                Text("\(summary.unchanged) unchanged since last import")
                            }
                            if summary.conflicts > 0 {
                                Text("\(summary.conflicts) conflicts kept both as suggestions to review")
                            }
                            if summary.skippedOrFailed > 0 {
                                Text("\(summary.skippedOrFailed) skipped or failed")
                            }
                            if let unresolved = job.plan?.unresolved, !unresolved.isEmpty {
                                Button("View \(unresolved.count) unresolved links in Keep notes connected \u{2192}") {
                                    dismiss()
                                    context.navigate("/knowledge/connect")
                                }
                                .buttonStyle(.plain)
                                .foregroundStyle(p.accent)
                            }
                        }
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)
                    }

                    if !summary.failures.isEmpty {
                        VStack(alignment: .leading, spacing: 4) {
                            ForEach(summary.failures, id: \.source) { fail in
                                Text("\(fail.source): \(fail.reason.isEmpty ? "skipped" : fail.reason)")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                            }
                        }
                        .padding(10)
                        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
                    }

                    if let actionError {
                        Text(actionError)
                            .vesperText(.small, theme)
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    }

                    HStack(spacing: 10) {
                        Button("Done") { dismiss() }
                            .buttonStyle(.vesper(.primary))
                        if job.state == "done" {
                            Button(isActing ? "Undoing\u{2026}" : "Undo this import") {
                                undoJob(id: job.id)
                            }
                            .buttonStyle(.vesper())
                            .disabled(isActing)
                        }
                    }
                }
                .padding(20)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        } else {
            previewBody(job: job)
        }
    }

    private func previewBody(job: KnowledgeImportJob) -> some View {
        let p = theme.palette
        let plan = job.plan
        let counts = knShellImportFilterCounts(plan: plan)
        let shown = knShellFilteredImportEntries(plan: plan, filter: filter)

        return VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    Text("Dry run \u{00B7} nothing has been written yet")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.secondaryText)

                    HStack(spacing: 8) {
                        metricBox(value: plan?.notes ?? 0, label: "notes")
                        metricBox(value: plan?.attachments ?? 0, label: "attachments")
                        metricBox(value: plan?.tags.count ?? 0, label: "tags")
                        metricBox(value: plan?.resolved ?? 0, label: "resolved")
                        metricBox(value: plan?.unresolved.count ?? 0, label: "unresolved")
                    }

                    FlowLayout(spacing: 6) {
                        ForEach(KnowledgeImportFilter.allCases, id: \.self) { f in
                            Button {
                                filter = f
                            } label: {
                                Text("\(f.label) (\(counts[f] ?? 0))")
                                    .font(.system(size: theme.pointSize(.small), weight: filter == f ? .semibold : .regular))
                                    .foregroundStyle(filter == f ? p.accent : p.secondaryText)
                                    .padding(.horizontal, 9)
                                    .padding(.vertical, 4)
                                    .background(filter == f ? theme.swiftUIColor("accent-soft", fallback: p.selected) : p.surface, in: RoundedRectangle(cornerRadius: 6))
                                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(filter == f ? p.accent : p.border))
                            }
                            .buttonStyle(.plain)
                        }
                    }

                    VStack(spacing: 0) {
                        if filter == .unresolved {
                            ForEach((plan?.unresolved ?? []).prefix(200), id: \.self) { name in
                                HStack {
                                    Image(systemName: "link").foregroundStyle(p.accent)
                                    Text(name).vesperText(.small, theme)
                                    Spacer()
                                }
                                .padding(.horizontal, 10)
                                .padding(.vertical, 6)
                                Divider().overlay(p.rowBorder)
                            }
                        } else {
                            ForEach(Array(shown.prefix(200).enumerated()), id: \.offset) { _, entry in
                                let info = knShellClassifyImportEntry(entry: entry)
                                HStack(spacing: 10) {
                                    Image(systemName: info.symbol)
                                        .foregroundStyle(p.secondaryText)
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(entry.source)
                                            .vesperText(.small, theme)
                                            .foregroundStyle(p.text)
                                            .lineLimit(1)
                                        if !info.note.isEmpty {
                                            Text(info.note)
                                                .font(.system(size: theme.pointSize(.micro) + 1))
                                                .foregroundStyle(p.tertiaryText)
                                                .lineLimit(1)
                                        }
                                    }
                                    Spacer()
                                    Text(entry.error != nil ? "skipped" : entry.path)
                                        .font(.system(size: theme.pointSize(.micro) + 1))
                                        .foregroundStyle(p.tertiaryText)
                                        .lineLimit(1)
                                }
                                .padding(.horizontal, 10)
                                .padding(.vertical, 6)
                                Divider().overlay(p.rowBorder)
                            }
                            if shown.isEmpty {
                                Text("Nothing here.")
                                    .vesperText(.small, theme)
                                    .foregroundStyle(p.tertiaryText)
                                    .padding(16)
                            }
                        }
                    }
                    .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))

                    HStack(spacing: 16) {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("When a page already exists")
                                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                .foregroundStyle(p.secondaryText)
                            Picker("Policy", selection: $policy) {
                                Text("Skip").tag(KnowledgeImportPolicy.skip)
                                Text("Replace").tag(KnowledgeImportPolicy.replace)
                                Text("Keep both").tag(KnowledgeImportPolicy.keepBoth)
                            }
                            .pickerStyle(.segmented)
                            .labelsHidden()
                            .frame(width: 260)
                        }
                        Spacer()
                    }
                }
                .padding(18)
            }

            Divider().overlay(p.border)
            HStack {
                if let actionError {
                    Text(actionError)
                        .vesperText(.small, theme)
                        .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                } else {
                    Text("You can undo the whole import afterwards.")
                        .vesperText(.small, theme)
                        .foregroundStyle(p.tertiaryText)
                }
                Spacer()
                Button("Cancel") { cancelJob(id: job.id) }
                    .buttonStyle(.vesper())
                    .disabled(isActing)
                Button("Import \(plan?.notes ?? 0) notes") { confirmJob(id: job.id) }
                    .buttonStyle(.vesper(.primary))
                    .disabled(isActing)
            }
            .padding(14)
        }
    }

    private func metricBox(value: Int, label: String) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 2) {
            Text("\(value)")
                .font(.system(size: 18, weight: .bold))
                .foregroundStyle(p.text)
            Text(label)
                .font(.system(size: theme.pointSize(.micro) + 1))
                .foregroundStyle(p.tertiaryText)
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
    }

    private func acceptSelectedURL(_ url: URL) {
        uploadError = nil
        selectedURL = url
        let accessed = url.startAccessingSecurityScopedResource()
        defer { if accessed { url.stopAccessingSecurityScopedResource() } }
        let size = (try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize).map(Int64.init) ?? 0
        selectedByteCount = size
    }

    private func startUpload() {
        guard let url = selectedURL, let client = context.store.client else { return }
        isUploading = true
        uploadError = nil
        let targetFolder = knShellNormalizeImportFolder(raw: folder)

        Task {
            defer { isUploading = false }
            do {
                let data: Data = try {
                    let accessed = url.startAccessingSecurityScopedResource()
                    defer { if accessed { url.stopAccessingSecurityScopedResource() } }
                    return try Data(contentsOf: url)
                }()
                let created = try await client.send(KnowledgeAPI.uploadVault(zipData: data, folder: targetFolder), timeout: 120)
                jobId = created.id
                job = created
            } catch {
                uploadError = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func confirmJob(id: String) {
        isActing = true
        actionError = nil
        Task {
            defer { isActing = false }
            do {
                job = try await context.store.mutate(
                    KnowledgeAPI.confirmImport(id: id, policy: policy),
                    invalidating: KnowledgeAPI.invalidation
                )
            } catch {
                actionError = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func cancelJob(id: String) {
        isActing = true
        actionError = nil
        Task {
            defer { isActing = false }
            do {
                _ = try await context.store.mutate(
                    KnowledgeAPI.cancelImport(id: id),
                    invalidating: KnowledgeAPI.invalidation
                )
                dismiss()
            } catch {
                actionError = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func undoJob(id: String) {
        isActing = true
        actionError = nil
        Task {
            defer { isActing = false }
            do {
                job = try await context.store.mutate(
                    KnowledgeAPI.undoImport(id: id),
                    invalidating: KnowledgeAPI.invalidation
                )
                controller.refreshAll(in: context)
            } catch {
                actionError = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}
