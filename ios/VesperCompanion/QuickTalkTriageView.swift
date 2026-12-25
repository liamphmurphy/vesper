import SwiftUI
import UIKit
import VesperCore

/// Hands-free "Quick Talk" Voice Triage sheet for iPhone (launched from the Action Button,
/// Lock Screen shortcut, Siri, or More). Opens straight into on-device listening and routes
/// speech to Knowledge Inbox capture, reminders, or spoken *Needs You* approvals.
struct QuickTalkTriageView: View {
    let connection: CompanionConnectionManager

    @Environment(\.dismiss) private var dismiss

    @State private var recognizer = LiveVoiceRecognizer()
    @State private var audio = LiveVoiceAudio()
    @State private var phase: Phase = .starting
    @State private var statusLine = "Starting microphone\u{2026}"
    @State private var lastResult: String?
    @State private var errorMessage: String?
    @State private var pendingNeedsYou: [API.InboxItem] = []
    @State private var silenceTask: Task<Void, Never>?
    @State private var orbTapHapticTick = 0
    @State private var commandSuccessHapticTick = 0

    private enum Phase {
        case starting, listening, processing, speaking, unavailable
    }

    var body: some View {
        NavigationStack {
            VStack(spacing: 18) {
                Spacer(minLength: 8)

                ZStack {
                    Circle()
                        .fill(orbTint.opacity(0.16))
                        .frame(width: 148 + CGFloat(audio.micLevel) * 34, height: 148 + CGFloat(audio.micLevel) * 34)
                        .animation(.easeOut(duration: 0.12), value: audio.micLevel)

                    Circle()
                        .fill(orbTint)
                        .frame(width: 96, height: 96)
                        .overlay {
                            Image(systemName: orbIcon)
                                .font(.system(size: 36, weight: .semibold))
                                .foregroundStyle(.white)
                        }
                }
                .contentShape(Circle())
                .onTapGesture {
                    orbTapHapticTick += 1
                    Task { await handleOrbTap() }
                }
                .sensoryFeedback(.impact(weight: .medium), trigger: orbTapHapticTick)
                .accessibilityAddTraits(.isButton)
                .accessibilityLabel(phase == .listening ? "Send spoken command now" : "Listen again")

                Text(statusLine)
                    .font(.headline)
                    .multilineTextAlignment(.center)

                if !recognizer.transcript.isEmpty {
                    Text("\u{201C}\(recognizer.transcript)\u{201D}")
                        .font(.body)
                        .foregroundStyle(.primary)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 16)
                        .padding(.vertical, 10)
                        .background(.thinMaterial, in: RoundedRectangle(cornerRadius: 12))
                } else if let lastResult {
                    Text(lastResult)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 16)
                }

                if let errorMessage {
                    Text(errorMessage)
                        .font(.footnote)
                        .foregroundStyle(.red)
                        .multilineTextAlignment(.center)
                }

                if let problem = recognizer.problem {
                    VStack(spacing: 8) {
                        Text(problem.message)
                            .font(.callout)
                            .multilineTextAlignment(.center)
                        if problem.needsSettings, let url = URL(string: UIApplication.openSettingsURLString) {
                            Button("Open Settings") { UIApplication.shared.open(url) }
                                .buttonStyle(.bordered)
                        }
                    }
                }

                Spacer()

                VStack(spacing: 6) {
                    Text("Try saying:")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                    Text("\u{201C}What's waiting on me?\u{201D} \u{00B7} \u{201C}Approve\u{201D} \u{00B7} \u{201C}Remind me to\u{2026}\u{201D} \u{00B7} \u{201C}Capture\u{2026}\u{201D}")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                }
                .padding(.bottom, 8)
            }
            .padding(20)
            .duskScreen()
            .navigationTitle("Quick Talk Triage")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") {
                        teardown()
                        dismiss()
                    }
                }
                ToolbarItem(placement: .primaryAction) {
                    if phase == .listening {
                        Button("Send") {
                            Task { await finishAndRoute() }
                        }
                        .disabled(recognizer.transcript.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                }
            }
        }
        .task {
            await beginListening()
        }
        .onDisappear {
            teardown()
        }
        .sensoryFeedback(.success, trigger: commandSuccessHapticTick)
    }

    private var orbTint: Color {
        switch phase {
        case .listening: return Dusk.accent
        case .processing: return .orange
        case .speaking: return .green
        case .starting: return .secondary
        case .unavailable: return .red
        }
    }

    private var orbIcon: String {
        switch phase {
        case .listening: return "waveform.and.mic"
        case .processing: return "ellipsis"
        case .speaking: return "speaker.wave.2.fill"
        case .starting: return "mic"
        case .unavailable: return "mic.slash.fill"
        }
    }

    private func beginListening() async {
        phase = .starting
        statusLine = "Starting microphone\u{2026}"
        errorMessage = nil
        guard await recognizer.authorize() else {
            phase = .unavailable
            statusLine = "Microphone unavailable"
            return
        }
        do {
            try audio.start()
        } catch {
            phase = .unavailable
            statusLine = "Audio unavailable"
            errorMessage = error.localizedDescription
            return
        }
        guard await recognizer.prepare(micFormat: audio.micFormat, router: audio.mic) else {
            phase = .unavailable
            statusLine = "Speech recognition unavailable"
            return
        }
        startUtterance()
    }

    private func startUtterance() {
        phase = .listening
        statusLine = "Listening\u{2026}"
        recognizer.start()
        silenceTask?.cancel()
        silenceTask = Task {
            while !Task.isCancelled && phase == .listening {
                try? await Task.sleep(for: .milliseconds(350))
                let text = recognizer.transcript.trimmingCharacters(in: .whitespacesAndNewlines)
                if !text.isEmpty && Date().timeIntervalSince(recognizer.lastChange) >= 1.6 {
                    await finishAndRoute()
                    return
                }
            }
        }
    }

    private func handleOrbTap() async {
        switch phase {
        case .listening:
            await finishAndRoute()
        case .speaking:
            audio.stopSpeech()
            startUtterance()
        case .unavailable:
            await beginListening()
        case .starting, .processing:
            break
        }
    }

    private func finishAndRoute() async {
        guard phase == .listening else { return }
        silenceTask?.cancel()
        phase = .processing
        statusLine = "Handling\u{2026}"
        let spoken = await recognizer.finish().value
        guard let command = ccCompQuickTalkParse(raw: spoken) else {
            startUtterance()
            return
        }

        guard let client = connection.apiClient else {
            errorMessage = "Your server isn't reachable right now."
            speakAndRelisten("Your server isn't reachable right now.")
            return
        }

        do {
            switch command {
            case .listNeedsYou:
                let resp = try await client.send(API.listInbox())
                pendingNeedsYou = resp.items.filter { $0.needsYou && !$0.resolved }
                let summary = QuickTalkTriageLogic.spokenSummary(for: resp.items)
                lastResult = summary
                speakAndRelisten(summary)

            case .approve(let code):
                let msg = try await resolvePendingApproval(client: client, approve: true, code: code)
                lastResult = msg
                commandSuccessHapticTick += 1
                speakAndRelisten(msg)

            case .decline(let code):
                let msg = try await resolvePendingApproval(client: client, approve: false, code: code)
                lastResult = msg
                commandSuccessHapticTick += 1
                speakAndRelisten(msg)

            case .reminder(let title):
                try await captureText(client: client, text: "Reminder: \(title)")
                let msg = "Saved reminder: \(title)."
                lastResult = msg
                commandSuccessHapticTick += 1
                speakAndRelisten(msg)

            case .captureNote(let text):
                try await captureText(client: client, text: text)
                let msg = "Captured to your Knowledge Inbox."
                lastResult = msg
                commandSuccessHapticTick += 1
                speakAndRelisten(msg)
            }
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            speakAndRelisten("That didn't go through. Try again.")
        }
    }

    private func captureText(client: APIClient, text: String) async throws {
        switch Capture.buildCaptureRequest(CaptureInput(kind: .note, text: text)) {
        case .failure(let err):
            throw CompanionIntentError.failed(err.message)
        case .success(let req):
            try await client.send(req)
        }
    }

    private func resolvePendingApproval(client: APIClient, approve: Bool, code: String?) async throws -> String {
        if pendingNeedsYou.isEmpty {
            let resp = try await client.send(API.listInbox())
            pendingNeedsYou = resp.items.filter { $0.needsYou && !$0.resolved }
        }
        let triageEntries: [ShVoiceTriageEntry]
        if code != nil, let triage = try? await apiMessagingBridgeListTriage(config: client.rustSessionConfig, transport: client.asRustTransport()) {
            triageEntries = triage.map { ShVoiceTriageEntry(code: $0.code, itemKind: $0.itemKind, itemId: $0.itemId) }
        } else {
            triageEntries = []
        }
        let pending = pendingNeedsYou.map {
            ShVoicePendingItem(id: $0.id, title: $0.title, needsYou: $0.needsYou, resolved: $0.resolved)
        }
        switch shVoiceTriageResolveApproval(
            pendingItems: pending,
            triageEntries: triageEntries,
            spokenCode: code,
            approve: approve
        ) {
        case .nonePending(let spokenMessage):
            return spokenMessage
        case .resolved(let itemId, let approvalId, _, let spokenMessage):
            let decision: API.DecideApprovalDecision = approve ? .approve : .deny
            _ = try await client.send(API.decideApproval(id: approvalId, decision: decision))
            pendingNeedsYou.removeAll { $0.id == itemId }
            return spokenMessage
        }
    }

    private func speakAndRelisten(_ text: String) {
        phase = .speaking
        statusLine = "Speaking\u{2026}"
        audio.speakWithSystemVoice(
            text,
            onStarted: {
                phase = .speaking
            },
            onEnd: {
                startUtterance()
            }
        )
    }

    private func teardown() {
        silenceTask?.cancel()
        silenceTask = nil
        recognizer.stop()
        audio.shutdown()
    }
}
