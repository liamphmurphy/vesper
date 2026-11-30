import AppKit
import SwiftUI
import VesperCore

// MARK: - Trigger Builder Sheet (Create & Edit Event Trigger)

struct TriggerBuilderSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let workflows: [API.Workflow]
    let spaces: [API.ChatSpace]
    let existing: WorkflowTrigger?
    let preselectedWorkflowId: String?
    let onSaved: (WorkflowTrigger) -> Void

    @State private var selectedWorkflowId = ""
    @State private var name = ""
    @State private var selectedKind = "recording_finished"
    @State private var filterValues: [String: String] = [:]
    @State private var selectedSpaceId = ""
    @State private var enabled = true
    @State private var cooldownSeconds = 0
    @State private var maxRunsPerHour = 20
    @State private var saving = false
    @State private var errorMessage: String?

    // One-time webhook secret handoff after creating a webhook trigger
    @State private var mintedTrigger: WorkflowTrigger?
    @State private var mintedSecret: String?
    @State private var copiedSecret = false
    @State private var copiedCurl = false

    private var selectedWorkflow: API.Workflow? {
        workflows.first(where: { $0.id == selectedWorkflowId })
    }

    private var activeMeta: AutomationsCatalog.TriggerKindMeta {
        AutomationsCatalog.triggerMeta(for: selectedKind)
    }

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 0) {
            // Header
            HStack(spacing: 12) {
                ZStack {
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .fill(theme.swiftUIColor("accent-soft", fallback: p.selected))
                        .frame(width: 36, height: 36)
                    Image(systemName: mintedSecret != nil ? "key.fill" : activeMeta.icon)
                        .font(.system(size: 16, weight: .semibold))
                        .foregroundStyle(p.accent)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text(
                        mintedSecret != nil
                            ? "Webhook Secret Created"
                            : (existing == nil ? "New Event Trigger" : "Edit Event Trigger")
                    )
                    .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                    .foregroundStyle(p.text)
                    Text(
                        mintedSecret != nil
                            ? "Copy this secret now — Vesper stores only its SHA-256 hash."
                            : "Fire a published workflow automatically when an event happens across Vesper."
                    )
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
                }
                Spacer()
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)

            Divider().overlay(p.border)

            if let secret = mintedSecret, let trigger = mintedTrigger {
                webhookSecretView(trigger: trigger, secret: secret, p: p)
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 16) {
                        if let errorMessage {
                            HStack(spacing: 8) {
                                Image(systemName: "exclamationmark.triangle.fill")
                                Text(errorMessage)
                                    .font(.system(size: theme.pointSize(.small)))
                            }
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                            .padding(10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(
                                theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.10)),
                                in: RoundedRectangle(cornerRadius: 8)
                            )
                        }

                        // Workflow + Name
                        VStack(alignment: .leading, spacing: 10) {
                            HStack(spacing: 12) {
                                VStack(alignment: .leading, spacing: 4) {
                                    Text("Target workflow")
                                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                                        .foregroundStyle(p.secondaryText)
                                    Picker("Workflow", selection: $selectedWorkflowId) {
                                        if workflows.isEmpty {
                                            Text("No workflows available").tag("")
                                        }
                                        ForEach(workflows, id: \.id) { wf in
                                            Text("\(wf.name) (\(wf.publishedVersion > 0 ? "v\(wf.publishedVersion)" : "Draft"))")
                                                .tag(wf.id)
                                        }
                                    }
                                    .labelsHidden()
                                    .disabled(existing != nil)
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)

                                VStack(alignment: .leading, spacing: 4) {
                                    Text("Trigger name")
                                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                                        .foregroundStyle(p.secondaryText)
                                    TextField("e.g. Post-Meeting Action Extractor", text: $name)
                                        .textFieldStyle(.roundedBorder)
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)
                            }

                            if let wf = selectedWorkflow, wf.publishedVersion == 0 {
                                HStack(spacing: 6) {
                                    Image(systemName: "info.circle.fill")
                                        .font(.system(size: 11))
                                    Text("“\(wf.name)” is still a Draft. You can create and dry-run this trigger now, then publish the workflow when ready for live events.")
                                        .font(.system(size: theme.pointSize(.micro) + 1))
                                }
                                .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                                .padding(.horizontal, 10)
                                .padding(.vertical, 6)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .background(
                                    theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.12)),
                                    in: RoundedRectangle(cornerRadius: 7)
                                )
                            }
                        }

                        // Event Trigger Kind Grid
                        VStack(alignment: .leading, spacing: 8) {
                            Text("WHEN THIS HAPPENS")
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                .foregroundStyle(p.tertiaryText)

                            LazyVGrid(columns: [GridItem(.flexible(), spacing: 8), GridItem(.flexible(), spacing: 8)], spacing: 8) {
                                ForEach(AutomationsCatalog.eventTriggerKinds) { meta in
                                    let active = selectedKind == meta.kind
                                    Button {
                                        guard existing == nil else { return }
                                        selectedKind = meta.kind
                                        filterValues = defaultFilters(for: meta.kind)
                                    } label: {
                                        HStack(alignment: .top, spacing: 9) {
                                            Image(systemName: meta.icon)
                                                .font(.system(size: 13, weight: .semibold))
                                                .foregroundStyle(active ? p.accent : p.secondaryText)
                                                .frame(width: 24, height: 24)
                                                .background(
                                                    (active ? p.accent : p.secondaryText).opacity(0.12),
                                                    in: RoundedRectangle(cornerRadius: 6)
                                                )

                                            VStack(alignment: .leading, spacing: 2) {
                                                HStack(spacing: 5) {
                                                    Text(meta.label)
                                                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                                        .foregroundStyle(p.text)
                                                        .lineLimit(1)
                                                    if meta.untrusted {
                                                        Text("Untrusted")
                                                            .font(.system(size: 8.5, weight: .semibold))
                                                            .foregroundStyle(theme.swiftUIColor("pill-human-fg", fallback: .orange))
                                                            .padding(.horizontal, 4)
                                                            .padding(.vertical, 1)
                                                            .background(
                                                                theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.14)),
                                                                in: Capsule()
                                                            )
                                                    }
                                                }
                                                Text(meta.summary)
                                                    .font(.system(size: theme.pointSize(.micro)))
                                                    .foregroundStyle(p.secondaryText)
                                                    .lineLimit(2)
                                                    .multilineTextAlignment(.leading)
                                            }
                                            Spacer(minLength: 0)
                                        }
                                        .padding(10)
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                        .background(
                                            active ? theme.swiftUIColor("accent-soft", fallback: p.selected) : p.surface,
                                            in: RoundedRectangle(cornerRadius: 9)
                                        )
                                        .overlay(
                                            RoundedRectangle(cornerRadius: 9)
                                                .stroke(active ? p.accent : p.border, lineWidth: active ? 1.5 : 1)
                                        )
                                        .contentShape(Rectangle())
                                    }
                                    .buttonStyle(.plain)
                                    .opacity(existing != nil && !active ? 0.5 : 1.0)
                                }
                            }
                        }

                        // Dynamic Filters for chosen trigger kind
                        if !activeMeta.filterFields.isEmpty {
                            VStack(alignment: .leading, spacing: 10) {
                                HStack {
                                    Text("EVENT FILTERS (OPTIONAL)")
                                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                        .foregroundStyle(p.tertiaryText)
                                    Spacer()
                                    Text("Leave blank to match all \(activeMeta.shortLabel.lowercased()) events")
                                        .font(.system(size: theme.pointSize(.micro)))
                                        .foregroundStyle(p.tertiaryText)
                                }

                                LazyVGrid(columns: [GridItem(.flexible(), spacing: 10), GridItem(.flexible(), spacing: 10)], spacing: 10) {
                                    ForEach(activeMeta.filterFields) { field in
                                        VStack(alignment: .leading, spacing: 3) {
                                            Text(field.label)
                                                .font(.system(size: theme.pointSize(.small), weight: .medium))
                                                .foregroundStyle(p.secondaryText)
                                            TextField(
                                                field.placeholder,
                                                text: Binding(
                                                    get: { filterValues[field.key] ?? "" },
                                                    set: { filterValues[field.key] = $0 }
                                                )
                                            )
                                            .textFieldStyle(.roundedBorder)
                                            .font(.system(size: theme.pointSize(.small)))
                                        }
                                    }
                                }
                            }
                            .padding(12)
                            .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
                            .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
                        }

                        // Scope, Enable & Rate-Limit Safeguards
                        VStack(alignment: .leading, spacing: 10) {
                            Text("SCOPE & LOOP SAFEGUARDS")
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                .foregroundStyle(p.tertiaryText)

                            HStack(spacing: 12) {
                                VStack(alignment: .leading, spacing: 3) {
                                    Text("Run inside Space")
                                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                                        .foregroundStyle(p.secondaryText)
                                    Picker("Space", selection: $selectedSpaceId) {
                                        Text("No Space (personal)").tag("")
                                        ForEach(spaces, id: \.id) { space in
                                            Text(space.name).tag(space.id)
                                        }
                                    }
                                    .labelsHidden()
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)

                                VStack(alignment: .leading, spacing: 3) {
                                    Text("Cooldown (seconds)")
                                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                                        .foregroundStyle(p.secondaryText)
                                    TextField("0", value: $cooldownSeconds, format: .number)
                                        .textFieldStyle(.roundedBorder)
                                        .frame(width: 110)
                                }

                                VStack(alignment: .leading, spacing: 3) {
                                    Text("Max runs / hour")
                                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                                        .foregroundStyle(p.secondaryText)
                                    TextField("20", value: $maxRunsPerHour, format: .number)
                                        .textFieldStyle(.roundedBorder)
                                        .frame(width: 110)
                                }
                            }

                            Toggle("Enable trigger immediately", isOn: $enabled)
                                .toggleStyle(.switch)
                                .controlSize(.small)
                        }
                        .padding(12)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
                        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
                    }
                    .padding(20)
                }

                Divider().overlay(p.border)

                HStack {
                    Text("Causation loop depth cap: 3 hops · Duplicate events auto-suppressed.")
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.tertiaryText)
                    Spacer()
                    Button("Cancel") { dismiss() }
                        .buttonStyle(.vesper(.outline))
                        .keyboardShortcut(.cancelAction)
                    Button(saving ? "Saving\u{2026}" : (existing == nil ? "Create Trigger" : "Save Changes")) {
                        save()
                    }
                    .buttonStyle(.vesper(.primary))
                    .disabled(saving || selectedWorkflowId.isEmpty)
                }
                .padding(.horizontal, 20)
                .padding(.vertical, 12)
            }
        }
        .frame(width: 680, height: 620)
        .background(p.background)
        .onAppear {
            if let existing {
                selectedWorkflowId = existing.workflowId
                name = existing.name
                selectedKind = existing.kind
                filterValues = existing.filter
                selectedSpaceId = existing.spaceId ?? ""
                enabled = existing.enabled
                cooldownSeconds = existing.cooldownSeconds
                maxRunsPerHour = existing.maxRunsPerHour
            } else {
                selectedWorkflowId = preselectedWorkflowId ?? workflows.first?.id ?? ""
                filterValues = defaultFilters(for: selectedKind)
            }
        }
    }

    private func webhookSecretView(trigger: WorkflowTrigger, secret: String, p: NativePalette) -> some View {
        let base = (context.baseURL()?.absoluteString ?? "http://127.0.0.1:8000").trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        let fullURL = "\(base)\(trigger.webhookPath)"
        let curlCmd = """
        curl -X POST "\(fullURL)" \\
          -H "Content-Type: application/json" \\
          -H "X-Vesper-Webhook-Secret: \(secret)" \\
          -d '{"event_type":"custom","message":"Hello from local webhook"}'
        """

        return VStack(alignment: .leading, spacing: 14) {
            VStack(alignment: .leading, spacing: 6) {
                Text("Endpoint URL")
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.secondaryText)
                Text(fullURL)
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .textSelection(.enabled)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Webhook Secret (shown once)")
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.secondaryText)
                HStack(spacing: 8) {
                    Text(secret)
                        .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                        .foregroundStyle(p.accent)
                        .textSelection(.enabled)
                        .lineLimit(1)
                    Spacer()
                    Button(copiedSecret ? "Copied!" : "Copy Secret") {
                        context.copyToClipboard(secret)
                        copiedSecret = true
                    }
                    .buttonStyle(.vesper(.primary))
                }
                .padding(10)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.accent.opacity(0.4)))
            }

            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    Text("Example cURL request")
                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                        .foregroundStyle(p.secondaryText)
                    Spacer()
                    Button(copiedCurl ? "Copied cURL" : "Copy cURL") {
                        context.copyToClipboard(curlCmd)
                        copiedCurl = true
                    }
                    .buttonStyle(.vesper(.outline))
                }
                Text(curlCmd)
                    .font(.system(size: 11, design: .monospaced))
                    .textSelection(.enabled)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
            }

            Spacer()

            HStack {
                Spacer()
                Button("Done") {
                    onSaved(trigger)
                    dismiss()
                }
                .buttonStyle(.vesper(.primary))
            }
        }
        .padding(20)
    }

    private func defaultFilters(for kind: String) -> [String: String] {
        switch kind {
        case "calendar_upcoming": return ["lead_minutes": "10"]
        case "recording_finished": return ["min_duration_sec": "60"]
        default: return [:]
        }
    }

    private func cleanedFilters() -> [String: String] {
        var out: [String: String] = [:]
        for (k, v) in filterValues {
            let trimmed = v.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                out[k] = trimmed
            }
        }
        return out
    }

    private func save() {
        guard !selectedWorkflowId.isEmpty, !saving else { return }
        let cleanName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let effectiveName = cleanName.isEmpty
            ? "\(activeMeta.shortLabel) \u{2192} \(selectedWorkflow?.name ?? "Workflow")"
            : cleanName
        let filters = cleanedFilters()
        let spaceId = selectedSpaceId.isEmpty ? nil : selectedSpaceId

        saving = true
        errorMessage = nil
        Task {
            defer { saving = false }
            do {
                if let existing {
                    let updated = try await context.store.mutate(
                        AutomationsAPI.updateTrigger(
                            id: existing.id,
                            body: UpdateTriggerBody(
                                name: effectiveName,
                                spaceId: spaceId,
                                clearSpace: spaceId == nil && existing.spaceId != nil ? true : nil,
                                filter: filters,
                                enabled: enabled,
                                cooldownSeconds: max(0, cooldownSeconds),
                                maxRunsPerHour: max(1, maxRunsPerHour)
                            )
                        ),
                        invalidating: AutomationsAPI.invalidation
                    )
                    onSaved(updated)
                    dismiss()
                } else {
                    let res = try await context.store.mutate(
                        AutomationsAPI.createTrigger(CreateTriggerBody(
                            workflowId: selectedWorkflowId,
                            spaceId: spaceId,
                            name: effectiveName,
                            kind: selectedKind,
                            filter: filters,
                            enabled: enabled,
                            cooldownSeconds: max(0, cooldownSeconds),
                            maxRunsPerHour: max(1, maxRunsPerHour)
                        )),
                        invalidating: AutomationsAPI.invalidation
                    )
                    if let secret = res.webhookSecret, !secret.isEmpty {
                        mintedTrigger = res.trigger
                        mintedSecret = secret
                    } else {
                        onSaved(res.trigger)
                        dismiss()
                    }
                }
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

// MARK: - Trigger Dry-Run & Live Test Sheet

struct TriggerTestSheet: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.dismiss) private var dismiss

    let trigger: WorkflowTrigger
    let onOpenRun: (String) -> Void

    @State private var payloadText = ""
    @State private var running = false
    @State private var errorMessage: String?
    @State private var result: TestTriggerResult?

    var body: some View {
        let p = theme.palette
        let meta = AutomationsCatalog.triggerMeta(for: trigger.kind)

        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
                ZStack {
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .fill(theme.swiftUIColor("accent-soft", fallback: p.selected))
                        .frame(width: 36, height: 36)
                    Image(systemName: "flask.fill")
                        .font(.system(size: 15, weight: .semibold))
                        .foregroundStyle(p.accent)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text("Test Trigger \u{00B7} \(trigger.name)")
                        .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                    HStack(spacing: 6) {
                        TonePill(label: meta.label, tone: "accent")
                        Text("\u{2192} \(trigger.workflowName)")
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.secondaryText)
                        if trigger.workflowPublishedVersion > 0 {
                            Text("v\(trigger.workflowPublishedVersion)")
                                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .foregroundStyle(p.tertiaryText)
                        } else {
                            TonePill(label: "Draft", tone: "human")
                        }
                    }
                }
                Spacer()
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)

            Divider().overlay(p.border)

            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    if !trigger.filter.isEmpty {
                        HStack(spacing: 6) {
                            Text("Active filters:")
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                .foregroundStyle(p.tertiaryText)
                            ForEach(trigger.filter.keys.sorted(), id: \.self) { key in
                                Text("\(key)=\(trigger.filter[key] ?? "")")
                                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                    .foregroundStyle(p.secondaryText)
                                    .padding(.horizontal, 7)
                                    .padding(.vertical, 2)
                                    .background(p.surface, in: Capsule())
                                    .overlay(Capsule().stroke(p.border))
                            }
                        }
                    }

                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Text("Simulated Event Payload (JSON)")
                                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                                .foregroundStyle(p.secondaryText)
                            Spacer()
                            Button("Reset Sample") {
                                payloadText = AutomationsCatalog.defaultSamplePayloadJSON(for: trigger.kind)
                            }
                            .buttonStyle(.plain)
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            .foregroundStyle(p.accent)
                        }

                        TextEditor(text: $payloadText)
                            .font(.system(size: 12, design: .monospaced))
                            .frame(height: 168)
                            .padding(6)
                            .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                            .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                    }

                    if let errorMessage {
                        Text(errorMessage)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                            .padding(10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(
                                theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.10)),
                                in: RoundedRectangle(cornerRadius: 8)
                            )
                    }

                    if let result {
                        resultCard(result, p: p)
                    }
                }
                .padding(20)
            }

            Divider().overlay(p.border)

            HStack(spacing: 8) {
                Button("Close") { dismiss() }
                    .buttonStyle(.vesper(.outline))
                    .keyboardShortcut(.cancelAction)

                Spacer()

                Button(running ? "Testing\u{2026}" : "Fire Live Run") {
                    runTest(dryRun: false)
                }
                .buttonStyle(.vesper(.outline))
                .disabled(running || trigger.workflowPublishedVersion == 0)
                .help(
                    trigger.workflowPublishedVersion == 0
                        ? "Publish “\(trigger.workflowName)” before firing a live run."
                        : "Start a real workflow run using this test payload"
                )

                Button(running ? "Running\u{2026}" : "Run Dry-Run") {
                    runTest(dryRun: true)
                }
                .buttonStyle(.vesper(.primary))
                .disabled(running)
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 12)
        }
        .frame(width: 640, height: 560)
        .background(p.background)
        .onAppear {
            payloadText = AutomationsCatalog.defaultSamplePayloadJSON(for: trigger.kind)
        }
    }

    private func resultCard(_ res: TestTriggerResult, p: NativePalette) -> some View {
        let meta = AutomationsCatalog.eventStatusMeta(res.status)
        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Image(systemName: res.matched ? "checkmark.circle.fill" : "line.3.horizontal.decrease.circle")
                    .font(.system(size: 15))
                    .foregroundStyle(res.matched ? theme.swiftUIColor("state-done", fallback: .green) : p.secondaryText)
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 6) {
                        Text(res.matched ? "Filter Matched" : "Filtered Out")
                            .font(.system(size: theme.pointSize(.body), weight: .semibold))
                            .foregroundStyle(p.text)
                        TonePill(label: meta.label, tone: meta.tone)
                    }
                    if !res.reason.isEmpty {
                        Text(res.reason)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.secondaryText)
                    }
                }
                Spacer()
                if let runId = res.workflowRunId, !runId.isEmpty {
                    Button("Open Run \u{2192}") {
                        dismiss()
                        onOpenRun(runId)
                    }
                    .buttonStyle(.vesper(.primary))
                }
            }

            if !res.formattedInput.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Formatted {{input}} passed to workflow")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                    ScrollView {
                        Text(res.formattedInput)
                            .font(.system(size: 11.5, design: .monospaced))
                            .foregroundStyle(p.text)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .frame(maxHeight: 150)
                    .padding(10)
                    .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                }
            }
        }
        .padding(14)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
    }

    private func runTest(dryRun: Bool) {
        errorMessage = nil
        let trimmed = payloadText.trimmingCharacters(in: .whitespacesAndNewlines)
        var parsedPayload: [String: JSONValue]? = nil
        if !trimmed.isEmpty {
            guard let data = trimmed.data(using: .utf8),
                  let decoded = try? JSONDecoder().decode([String: JSONValue].self, from: data) else {
                errorMessage = "Payload must be a valid JSON object (e.g. {\"title\":\"Weekly Sync\"})."
                return
            }
            parsedPayload = decoded
        }

        running = true
        Task {
            defer { running = false }
            do {
                let res = try await context.store.mutate(
                    AutomationsAPI.testTrigger(id: trigger.id, payload: parsedPayload, dryRun: dryRun),
                    invalidating: AutomationsAPI.invalidation
                )
                result = res
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}
