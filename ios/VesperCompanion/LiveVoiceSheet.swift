import SwiftUI
import UIKit
import VesperCore

/// Live Voice for a chat on iPhone: talk with the persona out loud, hands-free and with the screen
/// locked if you like. It listens, sends when you pause, speaks the answer in the persona's voice,
/// and lets you talk over the answer to cut it short. Closing the sheet ends it.
struct LiveVoiceSheet: View {
    let connection: CompanionConnectionManager
    let chatId: String
    let personaName: String

    @Environment(\.dismiss) private var dismiss
    @State private var controller: LiveVoiceController

    init(connection: CompanionConnectionManager, chatId: String, personaName: String) {
        self.connection = connection
        self.chatId = chatId
        self.personaName = personaName
        _controller = State(initialValue: LiveVoiceController(connection: connection, chatId: chatId, personaName: personaName))
    }

    var body: some View {
        VStack(spacing: 0) {
            header
            LiveVoiceOrb(name: personaName, phase: controller.turn.phase, level: controller.level, active: controller.ready && !controller.micMuted)
                .frame(height: 170)
                .contentShape(Rectangle())
                .onTapGesture { tapOrb() }
                .accessibilityAddTraits(.isButton)
                .accessibilityHint(controller.turn.phase == .replying ? "Interrupts \(personaName)" : "Sends what you've said now")
            status
                .padding(.bottom, 8)
            LiveVoiceTranscript(
                lines: controller.lines,
                personaName: personaName,
                pending: controller.turn.phase == .listening ? controller.recognizer.transcript : ""
            )
            notices
            controls
                .padding(.top, 12)
                .padding(.bottom, 20)
        }
        .padding(.horizontal, 20)
        .task {
            await controller.begin()
        }
        .onChange(of: connection.eventVersion) { _, _ in
            Task { await controller.refresh() }
        }
        .onDisappear {
            controller.end()
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Live Voice with \(personaName)")
    }

    // MARK: - Parts

    private var header: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(personaName)
                    .font(.headline)
                Label("Live Voice", systemImage: "waveform")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            if !controller.audio.routeName.isEmpty {
                Label(controller.audio.routeName, systemImage: controller.audio.routeIsHeadset ? "headphones" : "speaker.wave.2.fill")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .accessibilityLabel("Audio: \(controller.audio.routeName)")
            }
        }
        .padding(.top, 20)
    }

    private var status: some View {
        HStack(spacing: 8) {
            if showsMeter {
                LiveVoiceLevelMeter(level: controller.level)
            }
            Text(statusText)
                .font(.callout.weight(.medium))
                .contentTransition(.opacity)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 7)
        .background(.thinMaterial, in: Capsule())
        .animation(.easeOut(duration: 0.15), value: statusText)
        .accessibilityElement(children: .combine)
    }

    private var showsMeter: Bool {
        guard controller.ready, !controller.audio.suspended else { return false }
        switch controller.turn.phase {
        case .listening: return controller.recognizer.listening
        case .replying: return controller.audio.playing
        case .sending, .waiting: return false
        }
    }

    private var statusText: String {
        if controller.recognizer.problem != nil || controller.startError != nil { return "Microphone unavailable" }
        if controller.recognizer.downloadingModel { return "Downloading the speech model…" }
        if !controller.ready { return "Starting…" }
        if controller.audio.suspended { return "Paused by another app" }
        switch controller.turn.phase {
        case .listening: return controller.micMuted ? "Muted" : "Listening"
        case .sending: return "Sending…"
        case .waiting: return "\(personaName) is thinking"
        case .replying: return "\(personaName) is speaking"
        }
    }

    @ViewBuilder
    private var notices: some View {
        VStack(spacing: 8) {
            if let problem = controller.recognizer.problem {
                Text(problem.message)
                    .font(.callout)
                    .multilineTextAlignment(.center)
                HStack {
                    if problem.needsSettings, let url = URL(string: UIApplication.openSettingsURLString) {
                        Button("Open Settings") { UIApplication.shared.open(url) }
                    }
                    Button("Try Again") { Task { await controller.begin() } }
                }
                .buttonStyle(.bordered)
            } else if let startError = controller.startError {
                Text(startError)
                    .font(.callout)
                    .multilineTextAlignment(.center)
                Button("Try Again") { Task { await controller.begin() } }
                    .buttonStyle(.bordered)
            } else if controller.audio.suspended {
                Button("Resume") { controller.resumeAudio() }
                    .buttonStyle(.borderedProminent)
            }
            if let sendError = controller.sendError {
                Text(sendError)
                    .font(.footnote)
                    .foregroundStyle(.red)
                    .multilineTextAlignment(.center)
            }
            if let notice = controller.voiceNotice {
                Label("Your iPhone's voice is reading \(personaName)'s replies. \(notice)", systemImage: "exclamationmark.triangle")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
            }
        }
        .padding(.top, 8)
    }

    private var controls: some View {
        HStack(spacing: 36) {
            Button(action: controller.toggleMute) {
                Image(systemName: controller.micMuted ? "mic.slash.fill" : "mic.fill")
                    .font(.title2)
                    .frame(width: 64, height: 64)
                    .foregroundStyle(controller.micMuted ? Color.white : Color.primary)
                    .background(controller.micMuted ? Color.accentColor : Color(.secondarySystemFill), in: Circle())
            }
            .buttonStyle(.plain)
            .disabled(!controller.ready)
            .accessibilityLabel(controller.micMuted ? "Unmute microphone" : "Mute microphone")

            Button {
                controller.end()
                dismiss()
            } label: {
                Image(systemName: "phone.down.fill")
                    .font(.title2)
                    .frame(width: 64, height: 64)
                    .foregroundStyle(.white)
                    .background(Color.red, in: Circle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("End Live Voice")
        }
    }

    private func tapOrb() {
        if controller.turn.phase == .replying {
            controller.interrupt()
        } else {
            controller.sendNow()
        }
    }
}

/// The persona's initial in a ring that swells with the person's voice while listening and with
/// the persona's while it speaks, and breathes while it thinks.
private struct LiveVoiceOrb: View {
    let name: String
    let phase: LiveVoiceTurn.Phase
    let level: Float
    let active: Bool

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var breathe = false

    var body: some View {
        let thinking = phase == .sending || phase == .waiting
        let swell = reduceMotion ? 0 : (thinking ? (breathe ? 0.08 : 0) : CGFloat(level) * 0.25)
        ZStack {
            Circle()
                .fill(Color.accentColor.opacity(active ? 0.18 : 0.08))
                .frame(width: 128, height: 128)
                .scaleEffect(1.1 + swell)
            Circle()
                .fill(Color.accentColor.gradient)
                .frame(width: 104, height: 104)
            Text(initial)
                .font(.system(size: 44, weight: .semibold, design: .rounded))
                .foregroundStyle(.white)
        }
        .animation(.easeOut(duration: 0.12), value: level)
        .animation(thinking && !reduceMotion ? .easeInOut(duration: 0.9).repeatForever(autoreverses: true) : .default, value: breathe)
        .onChange(of: thinking, initial: true) { _, now in breathe = now }
        .frame(maxWidth: .infinity)
        .accessibilityLabel(name)
    }

    private var initial: String {
        name.trimmingCharacters(in: .whitespaces).first.map { String($0).uppercased() } ?? "?"
    }
}

/// Both sides of the conversation so far, newest at the bottom, with the person's words appearing
/// as they're recognized.
private struct LiveVoiceTranscript: View {
    let lines: [LiveVoiceController.Line]
    let personaName: String
    let pending: String

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 12) {
                ForEach(lines) { line in
                    row(speaker: line.speaker, text: rendered(line), cutShort: line.cutShort)
                        .id(line.id)
                }
                if !pending.isEmpty {
                    row(speaker: .person, text: AttributedString(pending), cutShort: false)
                        .opacity(0.6)
                }
            }
            .padding(.vertical, 8)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .defaultScrollAnchor(.bottom)
        .scrollIndicators(.hidden)
        .overlay {
            if lines.isEmpty && pending.isEmpty {
                Text("Say something to \(personaName).")
                    .font(.callout)
                    .foregroundStyle(.tertiary)
            }
        }
    }

    private func row(speaker: LiveVoiceController.Line.Speaker, text: AttributedString, cutShort: Bool) -> some View {
        VStack(alignment: speaker == .person ? .trailing : .leading, spacing: 3) {
            Text(speaker == .person ? "You" : personaName)
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)
            Text(text)
                .font(.body)
                .multilineTextAlignment(speaker == .person ? .trailing : .leading)
                .textSelection(.enabled)
            if cutShort {
                Text("Interrupted")
                    .font(.caption2)
                    .foregroundStyle(.tertiary)
            }
        }
        .frame(maxWidth: .infinity, alignment: speaker == .person ? .trailing : .leading)
    }

    /// A reply with its inline Markdown kept and block syntax left as text.
    private func rendered(_ line: LiveVoiceController.Line) -> AttributedString {
        guard line.speaker == .persona else { return AttributedString(line.text) }
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        return (try? AttributedString(markdown: line.text, options: options)) ?? AttributedString(line.text)
    }
}

/// Five bars that follow the level.
private struct LiveVoiceLevelMeter: View {
    let level: Float

    private static let weights: [CGFloat] = [0.5, 0.8, 1, 0.8, 0.5]

    var body: some View {
        HStack(spacing: 2) {
            ForEach(Self.weights.indices, id: \.self) { i in
                Capsule()
                    .fill(Color.accentColor)
                    .frame(width: 3, height: 4 + 12 * CGFloat(level) * Self.weights[i])
            }
        }
        .frame(height: 16)
        .animation(.easeOut(duration: 0.1), value: level)
        .accessibilityHidden(true)
    }
}
