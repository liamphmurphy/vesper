import Foundation
import VesperCore

/// Streams a reply's speech from `GET /api/v1/chats/{id}/messages/{messageId}/speech/stream`:
/// raw 16-bit mono PCM as the voice provider emits it (the server starts voicing a Live Voice
/// reply as it's stored, so this usually joins audio already on its way). It goes through a
/// session pinned to the paired Mac's certificate with the device's bearer token, exactly like
/// `APIClient`, whose own transport only returns whole bodies.
enum LiveVoiceSpeechStream {
    /// What the request came to once the server answered.
    enum Start: Sendable {
        case audio(sampleRate: Int)
        /// The voice provider is out of quota or rate limited (429); the message says which
        /// limit and when it lifts.
        case limited(String)
        /// The reply has no voice (the built-in Assistant, a persona with its voice off: 409),
        /// with the server's reason.
        case refused(String)
        /// Offline, a server error, or anything else without a reason worth showing.
        case failed
    }

    /// The server's PCM sample rate when it doesn't say.
    static let defaultSampleRate = 24_000
    /// Bytes per batch handed to the player: 50 ms at 24 kHz, well under the jitter buffer.
    private static let batchBytes = 2_400
    private static let maxErrorBytes = 16 * 1024

    static func request(client: APIClient, chatId: String, messageId: String) throws -> URLRequest {
        let path = "/api/v1/chats/\(APIPath.escape(chatId))/messages/\(APIPath.escape(messageId))/speech/stream"
        var request = URLRequest(url: try client.makeURL(path))
        request.httpShouldHandleCookies = false
        client.authorize(&request)
        return request
    }

    /// Runs the stream to its end (or until cancelled, or `onChunk` refuses a chunk). `onStart`
    /// is called once, as soon as the response headers arrive.
    @concurrent static func run(
        _ request: URLRequest,
        session: URLSession,
        onStart: @escaping @MainActor @Sendable (Start) -> Void,
        onChunk: @escaping @MainActor @Sendable (Data) -> Bool
    ) async {
        let bytes: URLSession.AsyncBytes
        let http: HTTPURLResponse
        do {
            let (b, response) = try await session.bytes(for: request)
            guard let h = response as? HTTPURLResponse else {
                await onStart(.failed)
                return
            }
            bytes = b
            http = h
        } catch {
            await onStart(.failed)
            return
        }

        guard http.statusCode == 200 else {
            let body = await collect(bytes, limit: maxErrorBytes)
            switch http.statusCode {
            case 429: await onStart(.limited(SpeechLimitMessage.from(body)))
            case 409: await onStart(.refused(APIClient.errorMessage(status: 409, body: body)))
            default: await onStart(.failed)
            }
            return
        }
        let rate = Int(http.value(forHTTPHeaderField: "X-Speech-Sample-Rate") ?? "") ?? defaultSampleRate
        await onStart(.audio(sampleRate: rate))

        var batch = Data()
        batch.reserveCapacity(batchBytes)
        do {
            for try await byte in bytes {
                batch.append(byte)
                if batch.count >= batchBytes {
                    guard await onChunk(batch) else { return }
                    batch.removeAll(keepingCapacity: true)
                }
            }
        } catch {
            // Cancelled or cut off: play what arrived, the player ends the clip there.
        }
        if !batch.isEmpty, !Task.isCancelled { _ = await onChunk(batch) }
    }

    private static func collect(_ bytes: URLSession.AsyncBytes, limit: Int) async -> Data {
        var body = Data()
        do {
            for try await byte in bytes {
                body.append(byte)
                if body.count >= limit { break }
            }
        } catch {}
        return body
    }
}
