import AVFoundation
import AVKit
import PDFKit
import QuickLook
import SwiftUI
import UIKit
import VesperCore

// MARK: - Downloaded Files

/// Files fetched through the authenticated API and kept in Caches. AVPlayer, PDFKit and Quick Look
/// need a URL they can open themselves, and the API wants the companion's bearer token over its
/// pinned session, so content is downloaded once and played from disk.
@MainActor
enum ChatMediaFiles {
    private static var inFlight: [String: Task<URL, Error>] = [:]

    static func localFile(client: APIClient, path: String, cacheKey: String, filename: String, contentType: String) async throws -> URL {
        let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
        let folder = caches
            .appendingPathComponent("chat-media", isDirectory: true)
            .appendingPathComponent(ccCompChatCardsLocalFilename(filename: cacheKey, fallbackStem: "item", contentType: ""), isDirectory: true)
        let file = folder.appendingPathComponent(
            ccCompChatCardsLocalFilename(filename: filename, fallbackStem: cacheKey, contentType: contentType)
        )
        if FileManager.default.fileExists(atPath: file.path) { return file }
        if let running = inFlight[file.path] { return try await running.value }

        let task = Task.detached(priority: .userInitiated) { () throws -> URL in
            let data = try await client.fetchRaw(path, accept: "*/*", timeout: 180)
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try data.write(to: file, options: .atomic)
            return file
        }
        inFlight[file.path] = task
        defer { inFlight[file.path] = nil }
        return try await task.value
    }
}

/// A downloaded file to show full screen.
struct ChatMediaPreview: Identifiable {
    let id = UUID()
    let url: URL
    let title: String
    let kind: CompanionChatCardsLogic.MediaKind
}

/// Full-screen viewer for a downloaded file: AVKit for video and audio, PDFKit for PDFs and Quick
/// Look for everything else (documents, spreadsheets, text), with a share button for saving it.
struct ChatMediaPreviewSheet: View {
    let preview: ChatMediaPreview
    @Environment(\.dismiss) private var dismiss
    @State private var player: AVPlayer?

    var body: some View {
        NavigationStack {
            Group {
                switch preview.kind {
                case .video, .audio:
                    VideoPlayer(player: player)
                        .background(Color.black)
                        .onAppear {
                            ChatAudioSession.activate()
                            let next = AVPlayer(url: preview.url)
                            player = next
                            next.play()
                        }
                        .onDisappear { player?.pause() }
                case .pdf:
                    ChatPDFKitView(url: preview.url)
                case .image, .other:
                    ChatQuickLookView(url: preview.url)
                }
            }
            .ignoresSafeArea(edges: .bottom)
            .navigationTitle(preview.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    ShareLink(item: preview.url) {
                        Image(systemName: "square.and.arrow.up")
                    }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Done") { dismiss() }
                }
            }
        }
    }
}

struct ChatPDFKitView: UIViewRepresentable {
    let url: URL

    func makeUIView(context: Context) -> PDFView {
        let view = PDFView()
        view.autoScales = true
        view.displayMode = .singlePageContinuous
        view.document = PDFDocument(url: url)
        return view
    }

    func updateUIView(_ view: PDFView, context: Context) {
        if view.document?.documentURL != url {
            view.document = PDFDocument(url: url)
        }
    }
}

struct ChatQuickLookView: UIViewControllerRepresentable {
    let url: URL

    func makeCoordinator() -> Coordinator { Coordinator(url: url) }

    func makeUIViewController(context: Context) -> QLPreviewController {
        let controller = QLPreviewController()
        controller.dataSource = context.coordinator
        return controller
    }

    func updateUIViewController(_ controller: QLPreviewController, context: Context) {}

    final class Coordinator: NSObject, QLPreviewControllerDataSource {
        let url: URL
        init(url: URL) { self.url = url }

        func numberOfPreviewItems(in controller: QLPreviewController) -> Int { 1 }

        func previewController(_ controller: QLPreviewController, previewItemAt index: Int) -> any QLPreviewItem {
            url as NSURL
        }
    }
}

// MARK: - Audio Playback

/// Playing chat audio should be heard with the ringer switch on silent, like any media app.
@MainActor
enum ChatAudioSession {
    static func activate() {
        let session = AVAudioSession.sharedInstance()
        try? session.setCategory(.playback, mode: .default)
        try? session.setActive(true)
    }
}

/// One inline audio player: downloads on first play, then plays, pauses and seeks.
@MainActor
@Observable
final class ChatAudioPlayback {
    enum Phase: Equatable { case idle, loading, ready, failed(String) }

    private(set) var phase: Phase = .idle
    private(set) var isPlaying = false
    private(set) var current: Double = 0
    private(set) var duration: Double = 0
    @ObservationIgnored private var player: AVPlayer?
    @ObservationIgnored private var ticker: Task<Void, Never>?

    var progress: Double { duration > 0 ? min(1, current / duration) : 0 }

    func toggle(load: @escaping @MainActor () async throws -> URL) {
        if isPlaying {
            pause()
            return
        }
        if let player {
            play(player)
            return
        }
        guard phase != .loading else { return }
        phase = .loading
        Task {
            do {
                let url = try await load()
                let next = AVPlayer(url: url)
                player = next
                phase = .ready
                play(next)
            } catch {
                phase = .failed((error as? APIError)?.userMessage ?? error.localizedDescription)
            }
        }
    }

    func seek(toFraction fraction: Double) {
        guard let player, duration > 0 else { return }
        let target = max(0, min(duration, fraction * duration))
        current = target
        player.seek(to: CMTime(seconds: target, preferredTimescale: 600))
    }

    func pause() {
        player?.pause()
        isPlaying = false
        ticker?.cancel()
    }

    private func play(_ player: AVPlayer) {
        ChatAudioSession.activate()
        if duration > 0, current >= duration - 0.1 {
            player.seek(to: .zero)
            current = 0
        }
        player.play()
        isPlaying = true
        ticker?.cancel()
        // Polled rather than observed: a periodic time observer's callback isn't main-actor
        // isolated, and four updates a second is all the progress bar needs.
        ticker = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(250))
                guard let self, let player = self.player else { return }
                let now = player.currentTime().seconds
                if now.isFinite { self.current = now }
                if let total = player.currentItem?.duration.seconds, total.isFinite, total > 0 {
                    self.duration = total
                }
                if player.timeControlStatus == .paused, self.duration > 0, self.current >= self.duration - 0.1 {
                    self.isPlaying = false
                    return
                }
            }
        }
    }
}

/// Play button, scrubber and clock for a `ChatAudioPlayback`.
struct ChatAudioControlsView: View {
    let playback: ChatAudioPlayback
    let fallbackDurationMs: Int
    let load: @MainActor () async throws -> URL

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 10) {
                Button {
                    playback.toggle(load: load)
                } label: {
                    Group {
                        if playback.phase == .loading {
                            ProgressView()
                        } else {
                            Image(systemName: playback.isPlaying ? "pause.circle.fill" : "play.circle.fill")
                                .font(.title)
                        }
                    }
                    .frame(width: 34, height: 34)
                }
                .buttonStyle(.plain)
                .foregroundStyle(Color.accentColor)
                .accessibilityLabel(playback.isPlaying ? "Pause" : "Play")

                Slider(
                    value: Binding(
                        get: { playback.progress },
                        set: { playback.seek(toFraction: $0) }
                    )
                )
                .disabled(playback.duration <= 0)

                Text(clock)
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(.secondary)
            }
            if case .failed(let message) = playback.phase {
                Text(message)
                    .font(.caption2)
                    .foregroundStyle(.red)
            }
        }
        .onDisappear { playback.pause() }
    }

    private var clock: String {
        let total = playback.duration > 0 ? Int(playback.duration * 1000) : fallbackDurationMs
        if playback.current > 0 {
            return "\(ChatCardDisplay.mediaClock(ms: Int(playback.current * 1000))) / \(ChatCardDisplay.mediaClock(ms: total))"
        }
        return ChatCardDisplay.mediaClock(ms: total)
    }
}

// MARK: - Attachment Card

/// A file on a message. Images show inline; audio plays inline; video, PDFs and other files open
/// full screen after downloading through the authenticated attachment endpoint.
struct ChatAttachmentCardView: View {
    let attachment: API.ChatAttachment
    let client: APIClient?

    @State private var playback = ChatAudioPlayback()
    @State private var opening = false
    @State private var errorMessage: String?
    @State private var preview: ChatMediaPreview?

    private var kind: CompanionChatCardsLogic.MediaKind {
        ccCompChatCardsMediaKind(contentType: attachment.contentType, filename: attachment.filename)
    }

    private var contentPath: String {
        "/api/v1/chat-attachments/\(APIPath.escape(attachment.id))/content"
    }

    var body: some View {
        switch kind {
        case .image:
            AuthenticatedRemoteImage(client: client, path: contentPath, maxHeight: 220)
        case .audio:
            VStack(alignment: .leading, spacing: 6) {
                fileHeader(trailing: nil)
                ChatAudioControlsView(playback: playback, fallbackDurationMs: 0, load: download)
            }
            .padding(10)
            .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
        case .video, .pdf, .other:
            Button {
                open()
            } label: {
                fileHeader(trailing: opening ? "progress" : (kind == .video ? "play.circle" : "eye"))
                    .padding(10)
                    .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
            }
            .buttonStyle(.plain)
            .disabled(opening)
            .fullScreenCover(item: $preview) { ChatMediaPreviewSheet(preview: $0) }
        }
    }

    private func fileHeader(trailing: String?) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 10) {
                Image(systemName: ccCompChatCardsMediaSymbol(kind: kind))
                    .font(.title3)
                    .foregroundStyle(kind == .pdf ? Color.red : Color.accentColor)
                    .frame(width: 26)
                VStack(alignment: .leading, spacing: 2) {
                    Text(attachment.filename.isEmpty ? "Attachment" : attachment.filename)
                        .font(.callout.weight(.medium))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Text(ChatCardDisplay.formattedFileSize(attachment.sizeBytes))
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                }
                Spacer(minLength: 6)
                if trailing == "progress" {
                    ProgressView()
                } else if let trailing {
                    Image(systemName: trailing)
                        .foregroundStyle(.secondary)
                }
            }
            if let errorMessage {
                Text(errorMessage)
                    .font(.caption2)
                    .foregroundStyle(.red)
            }
        }
        .frame(maxWidth: 360, alignment: .leading)
    }

    private func download() async throws -> URL {
        guard let client else { throw APIError.unreachable }
        return try await ChatMediaFiles.localFile(
            client: client,
            path: contentPath,
            cacheKey: "attachment-\(attachment.id)",
            filename: attachment.filename,
            contentType: attachment.contentType
        )
    }

    private func open() {
        guard !opening else { return }
        opening = true
        errorMessage = nil
        Task {
            defer { opening = false }
            do {
                let url = try await download()
                preview = ChatMediaPreview(url: url, title: attachment.filename, kind: kind)
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

// MARK: - Generated Audio & Video

/// Audio and video a persona generated under one message, kept current by `ChatMediaStore`.
struct ChatMessageMediaView: View {
    let chatId: String
    let messageId: String
    let client: APIClient?

    var body: some View {
        let snap = ChatMediaStore.shared.snapshot(chatId)
        let media = CompanionChatCardsLogic.media(for: messageId, audios: snap.audios, videos: snap.videos)
        if !media.audios.isEmpty || !media.videos.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                ForEach(media.audios, id: \.id) { audio in
                    ChatGeneratedAudioCardView(chatId: chatId, audio: audio, client: client)
                }
                ForEach(media.videos, id: \.id) { video in
                    ChatGeneratedVideoCardView(chatId: chatId, video: video, client: client)
                }
            }
        }
    }
}

struct ChatGeneratedAudioCardView: View {
    let chatId: String
    let audio: API.ChatAudio
    let client: APIClient?

    @State private var playback = ChatAudioPlayback()
    @State private var stopping = false
    @State private var errorMessage: String?
    @State private var showLyrics = false

    private var isMusic: Bool { audio.sourceKind?.rawValue == "music" }

    var body: some View {
        let stateRaw = audio.state.rawValue
        let badge = ChatCardDisplay.stateBadge(for: stateRaw)
        let stages = isMusic ? ChatCardDisplay.musicStages : ChatCardDisplay.audioStages
        let bars = ChatCardDisplay.waveBars(peaks: audio.peaks, count: 48)
        let durationMs = audio.output?.durationMs ?? audio.durationMs

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: isMusic ? "music.note" : "waveform")
                    .foregroundStyle(Color.accentColor)
                VStack(alignment: .leading, spacing: 1) {
                    Text(audio.title.isEmpty ? (isMusic ? "Generated music" : "Generated audio") : audio.title)
                        .font(.subheadline.weight(.semibold))
                        .lineLimit(1)
                    Text("\(ChatCardDisplay.mediaClock(ms: durationMs)) · \(audio.method)")
                        .font(.caption2.monospaced())
                        .foregroundStyle(.secondary)
                }
                Spacer(minLength: 6)
                ChatMediaBadge(label: badge.label, tone: badge.tone)
            }

            // Bars fill with the accent as playback passes them.
            HStack(alignment: .center, spacing: 2) {
                ForEach(Array(bars.enumerated()), id: \.offset) { idx, height in
                    let played = Double(idx) / Double(max(1, bars.count)) < playback.progress
                    RoundedRectangle(cornerRadius: 1.5)
                        .fill(stateRaw == "done" ? (played ? Color.accentColor : Color.accentColor.opacity(0.35)) : Color.secondary.opacity(0.3))
                        .frame(maxWidth: .infinity)
                        .frame(height: max(3, CGFloat(height) * 26))
                }
            }
            .frame(height: 28)

            if stateRaw == "done" {
                ChatAudioControlsView(playback: playback, fallbackDurationMs: durationMs, load: download)
            } else {
                ChatMediaStagesView(
                    stages: stages,
                    states: ChatCardDisplay.mediaStageStates(stages: stages, currentStage: audio.stage.rawValue, state: stateRaw),
                    note: audio.stageNote
                )
            }

            if let lyrics = audio.lyrics, !lyrics.isEmpty {
                DisclosureGroup("Lyrics", isExpanded: $showLyrics) {
                    Text(lyrics)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.top, 4)
                }
                .font(.caption.weight(.medium))
            }

            if let err = audio.error, !err.isEmpty {
                Text(err)
                    .font(.caption)
                    .foregroundStyle(.red)
            }

            if stateRaw == "running" {
                Button(role: .destructive) {
                    stop()
                } label: {
                    Label(stopping ? "Stopping…" : "Stop", systemImage: "stop.fill")
                        .font(.caption.weight(.semibold))
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(stopping)
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.caption2)
                    .foregroundStyle(.red)
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }

    private func download() async throws -> URL {
        guard let client else { throw APIError.unreachable }
        return try await ChatMediaFiles.localFile(
            client: client,
            path: "/api/v1/chats/\(APIPath.escape(chatId))/audio/\(APIPath.escape(audio.id))/content",
            cacheKey: "audio-\(audio.id)-\(audio.updatedAt)",
            filename: audio.output?.filename ?? audio.title,
            contentType: audio.output?.contentType ?? "audio/mpeg"
        )
    }

    private func stop() {
        guard let client, !stopping else { return }
        stopping = true
        errorMessage = nil
        Task {
            defer { stopping = false }
            do {
                _ = try await client.send(API.stopChatAudio(id: chatId, audioId: audio.id))
                await ChatMediaStore.shared.refreshIfDue(chatId: chatId, client: client, force: true)
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

struct ChatGeneratedVideoCardView: View {
    let chatId: String
    let video: API.ChatVideo
    let client: APIClient?

    @State private var player: AVPlayer?
    @State private var loading = false
    @State private var errorMessage: String?

    var body: some View {
        let stateRaw = video.state.rawValue
        let badge = ChatCardDisplay.stateBadge(for: stateRaw)

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: "film")
                    .foregroundStyle(Color.accentColor)
                VStack(alignment: .leading, spacing: 1) {
                    Text(video.title.isEmpty ? "Generated video" : video.title)
                        .font(.subheadline.weight(.semibold))
                        .lineLimit(1)
                    Text(ChatCardDisplay.videoPlannedMeta(
                        width: video.width,
                        height: video.height,
                        fps: video.fps,
                        durationMs: video.output?.durationMs ?? video.durationMs
                    ))
                    .font(.caption2.monospaced())
                    .foregroundStyle(.secondary)
                }
                Spacer(minLength: 6)
                ChatMediaBadge(label: badge.label, tone: badge.tone)
            }

            if stateRaw == "done" {
                if let player {
                    VideoPlayer(player: player)
                        .aspectRatio(aspect, contentMode: .fit)
                        .frame(maxHeight: 320)
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                        .onDisappear { player.pause() }
                } else {
                    Button {
                        loadAndPlay()
                    } label: {
                        ZStack {
                            RoundedRectangle(cornerRadius: 8)
                                .fill(Color.black.opacity(0.85))
                            if loading {
                                ProgressView().tint(.white)
                            } else {
                                Image(systemName: "play.circle.fill")
                                    .font(.system(size: 44))
                                    .foregroundStyle(.white)
                            }
                        }
                        .aspectRatio(aspect, contentMode: .fit)
                        .frame(maxHeight: 220)
                    }
                    .buttonStyle(.plain)
                    .disabled(loading)
                    .accessibilityLabel("Play video")
                }
            } else {
                if video.framesTotal > 0 && stateRaw == "running" {
                    ProgressView(value: Double(video.framesDone), total: Double(video.framesTotal))
                }
                ChatMediaStagesView(
                    stages: ChatCardDisplay.videoStages,
                    states: ChatCardDisplay.mediaStageStates(stages: ChatCardDisplay.videoStages, currentStage: video.stage.rawValue, state: stateRaw),
                    note: video.stageNote
                )
            }

            if let err = video.error, !err.isEmpty {
                Text(err)
                    .font(.caption)
                    .foregroundStyle(.red)
            }
            if let errorMessage {
                Text(errorMessage)
                    .font(.caption2)
                    .foregroundStyle(.red)
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }

    private var aspect: CGFloat {
        guard video.width > 0, video.height > 0 else { return 16.0 / 9.0 }
        return CGFloat(video.width) / CGFloat(video.height)
    }

    private func loadAndPlay() {
        guard let client, !loading else { return }
        loading = true
        errorMessage = nil
        Task {
            defer { loading = false }
            do {
                let url = try await ChatMediaFiles.localFile(
                    client: client,
                    path: "/api/v1/chats/\(APIPath.escape(chatId))/videos/\(APIPath.escape(video.id))/content",
                    cacheKey: "video-\(video.id)-\(video.updatedAt)",
                    filename: video.output?.filename ?? video.title,
                    contentType: video.output?.contentType ?? "video/mp4"
                )
                ChatAudioSession.activate()
                let next = AVPlayer(url: url)
                player = next
                next.play()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

// MARK: - Library PDF Card

/// A ```pdf fence: a PDF saved in the Library, opened in PDFKit.
struct ChatPDFCardView: View {
    let itemId: String
    let client: APIClient?

    @State private var item: API.LibraryItem?
    @State private var opening = false
    @State private var errorMessage: String?
    @State private var preview: ChatMediaPreview?

    private var title: String {
        guard let item else { return "PDF Document" }
        return item.title.isEmpty ? item.filename : item.title
    }

    var body: some View {
        Button {
            open()
        } label: {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 10) {
                    Image(systemName: "doc.richtext.fill")
                        .font(.title3)
                        .foregroundStyle(.red)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(title)
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(.primary)
                            .lineLimit(2)
                        Text(item.map { ChatCardDisplay.formattedFileSize($0.sizeBytes) } ?? "Saved in Library")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                    Spacer(minLength: 6)
                    if opening {
                        ProgressView()
                    } else {
                        Image(systemName: "chevron.right")
                            .font(.caption)
                            .foregroundStyle(.tertiary)
                    }
                }
                if let errorMessage {
                    Text(errorMessage)
                        .font(.caption2)
                        .foregroundStyle(.red)
                }
            }
            .padding(12)
            .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
        }
        .buttonStyle(.plain)
        .disabled(opening)
        .fullScreenCover(item: $preview) { ChatMediaPreviewSheet(preview: $0) }
        .task(id: itemId) {
            guard item == nil, let client else { return }
            item = try? await client.send(API.getLibraryItem(itemId: itemId))
        }
    }

    private func open() {
        guard let client, !opening else { return }
        opening = true
        errorMessage = nil
        Task {
            defer { opening = false }
            do {
                let url = try await ChatMediaFiles.localFile(
                    client: client,
                    path: "/api/v1/library/\(APIPath.escape(itemId))/content",
                    cacheKey: "library-\(itemId)",
                    filename: item?.filename ?? "\(title).pdf",
                    contentType: item?.contentType ?? "application/pdf"
                )
                preview = ChatMediaPreview(url: url, title: title, kind: .pdf)
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

// MARK: - Shared Pieces

struct ChatMediaBadge: View {
    let label: String
    let tone: Tone

    var body: some View {
        Text(label)
            .font(.caption2.weight(.semibold))
            .padding(.horizontal, 7)
            .padding(.vertical, 2)
            .background(color.opacity(0.15), in: Capsule())
            .foregroundStyle(color)
    }

    private var color: Color {
        switch tone {
        case .done: .green
        case .blocked, .danger: .red
        case .human, .warning: .orange
        case .accent: .accentColor
        case .neutral: .secondary
        }
    }
}

struct ChatMediaStagesView: View {
    let stages: [ChatMediaStage]
    let states: [ChatMediaStageState]
    let note: String

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 10) {
                    ForEach(Array(zip(stages, states).enumerated()), id: \.offset) { _, pair in
                        HStack(spacing: 4) {
                            Image(systemName: icon(pair.1))
                                .font(.caption2)
                                .foregroundStyle(color(pair.1))
                            Text(pair.0.label)
                                .font(.caption2)
                                .foregroundStyle(pair.1 == .pending ? .secondary : .primary)
                        }
                    }
                }
            }
            if !note.isEmpty {
                Text(note)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }
        }
    }

    private func icon(_ state: ChatMediaStageState) -> String {
        switch state {
        case .done: "checkmark.circle.fill"
        case .active: "circle.dotted"
        case .failed: "xmark.circle.fill"
        case .pending: "circle"
        }
    }

    private func color(_ state: ChatMediaStageState) -> Color {
        switch state {
        case .done: .green
        case .active: .accentColor
        case .failed: .red
        case .pending: .secondary
        }
    }
}
