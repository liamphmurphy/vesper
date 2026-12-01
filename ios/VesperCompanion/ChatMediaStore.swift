import Foundation
import Observation
import VesperCore

/// A chat's generated audio, videos and canvases, fetched once per chat and shared by every message
/// row. The API lists them per chat, not per message, so rows asking for their own would repeat the
/// same three requests for every message on screen.
@MainActor
@Observable
final class ChatMediaStore {
    static let shared = ChatMediaStore()

    struct Snapshot {
        var audios: [API.ChatAudio] = []
        var videos: [API.ChatVideo] = []
        var canvases: [API.ChatCanvasSummary] = []
        var loadedAt: Date?

        var anyInProgress: Bool {
            audios.contains { CompanionChatCardsLogic.isMediaInProgress($0.state.rawValue) }
                || videos.contains { CompanionChatCardsLogic.isMediaInProgress($0.state.rawValue) }
        }
    }

    private(set) var byChat: [String: Snapshot] = [:]
    @ObservationIgnored private var loading: Set<String> = []

    func snapshot(_ chatId: String) -> Snapshot {
        byChat[chatId] ?? Snapshot()
    }

    /// Fetches the chat's media when its copy is stale (sooner while something is still rendering).
    func refreshIfDue(chatId: String, client: APIClient?, force: Bool = false) async {
        guard let client, !loading.contains(chatId) else { return }
        let current = snapshot(chatId)
        guard force || CompanionChatCardsLogic.mediaRefreshDue(
            lastLoaded: current.loadedAt,
            now: Date(),
            anyInProgress: current.anyInProgress
        ) else { return }

        loading.insert(chatId)
        defer { loading.remove(chatId) }
        async let audioList = try? client.send(API.listChatAudio(id: chatId))
        async let videoList = try? client.send(API.listChatVideos(id: chatId))
        async let canvasList = try? client.send(API.listChatCanvases(id: chatId))
        let (audios, videos, canvases) = await (audioList, videoList, canvasList)

        var next = current
        if let audios { next.audios = audios.audio }
        if let videos { next.videos = videos.videos }
        if let canvases { next.canvases = canvases.canvases }
        next.loadedAt = Date()
        byChat[chatId] = next
    }

    /// Keeps a message's media current while its row is on screen: one fetch when it appears, then
    /// polling only while audio or video under it is still being made.
    func watch(chatId: String, messageId: String, client: APIClient?) async {
        while !Task.isCancelled {
            await refreshIfDue(chatId: chatId, client: client)
            let snap = snapshot(chatId)
            let mine = CompanionChatCardsLogic.media(for: messageId, audios: snap.audios, videos: snap.videos)
            let busy = mine.audios.contains { CompanionChatCardsLogic.isMediaInProgress($0.state.rawValue) }
                || mine.videos.contains { CompanionChatCardsLogic.isMediaInProgress($0.state.rawValue) }
            guard busy else { return }
            try? await Task.sleep(for: .seconds(3))
        }
    }
}
