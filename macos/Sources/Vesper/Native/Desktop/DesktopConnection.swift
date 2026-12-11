import AppKit
import AVFoundation
import Foundation
import VesperCore

/// Authenticated binary WebSocket client for `/api/v1/desktops/{id}/stream`.
///
/// Feeds incoming `PORT_DISPLAY` binary envelopes straight into Rust's
/// `DtDesktopDecoder` (UniFFI) and notifies `DesktopCanvasView` whenever dirty
/// BGRA8888 rectangles are ready to upload to Metal.
@MainActor
@Observable
final class DesktopConnection {
    enum State: Equatable {
        case disconnected
        case connecting
        case connected
        case failed(String)
    }

    enum CodecPreference: String, CaseIterable, Equatable {
        case auto
        case raw
        case zlib
        case jpeg
        case webp

        var label: String {
            switch self {
            case .auto: return "Auto"
            case .raw: return "Raw (Local)"
            case .zlib: return "Zlib"
            case .jpeg: return "JPEG (WAN)"
            case .webp: return "WebP"
            }
        }

        func wireCode(isLoopback: Bool) -> UInt8 {
            switch self {
            case .auto: return isLoopback ? 0 : 2
            case .raw: return 0
            case .zlib: return 1
            case .jpeg: return 2
            case .webp: return 3
            }
        }
    }

    /// `MAX_DISPLAY_FRAME_SIZE` (32 MiB) plus the 6-byte display header, from
    /// `rust/crates/vesper-guest-proto/src/display.rs`.
    static let maxDisplayMessageSize = (32 << 20) + 6

    private(set) var state: State = .disconnected {
        didSet {
            if oldValue != state {
                for observer in stateObservers.values {
                    observer(state)
                }
            }
        }
    }
    private(set) var width: Int = 1280
    private(set) var height: Int = 800
    private(set) var scaleX100: Int = 200
    private(set) var latencyMs: Double?
    private(set) var fps: Double = 0
    private(set) var lastError: String?
    var codecPreference: CodecPreference = .auto
    var audioMuted: Bool = false {
        didSet { audioPlayer.muted = audioMuted }
    }

    @ObservationIgnored let decoder = DtDesktopDecoder()
    @ObservationIgnored private let audioPlayer = DesktopAudioPlayer()
    @ObservationIgnored private var isLoopbackHost = true
    @ObservationIgnored private var frameObservers: [UUID: ([DtTileRect], Bool) -> Void] = [:]
    @ObservationIgnored private var stateObservers: [UUID: (State) -> Void] = [:]

    func addFrameObserver(_ observer: @escaping ([DtTileRect], Bool) -> Void) -> UUID {
        let id = UUID()
        frameObservers[id] = observer
        return id
    }

    func removeFrameObserver(_ id: UUID) {
        frameObservers.removeValue(forKey: id)
    }

    func addStateObserver(_ observer: @escaping (State) -> Void) -> UUID {
        let id = UUID()
        stateObservers[id] = observer
        return id
    }

    func removeStateObserver(_ id: UUID) {
        stateObservers.removeValue(forKey: id)
    }

    @ObservationIgnored private var session: URLSession?
    @ObservationIgnored private var task: URLSessionWebSocketTask?
    @ObservationIgnored private var receiving: Task<Void, Never>?
    @ObservationIgnored private var pinging: Task<Void, Never>?
    @ObservationIgnored private var pendingPings: [UInt64: ContinuousClock.Instant] = [:]
    @ObservationIgnored private var nextNonce: UInt64 = 1
    @ObservationIgnored private var frameTimes: [ContinuousClock.Instant] = []
    @ObservationIgnored private var lastSentClipboard: String?
    @ObservationIgnored private var lastReceivedClipboard: String?

    func connect(
        base: URL,
        desktopId: String,
        width: Int,
        height: Int,
        scaleX100: Int,
        client: APIClient
    ) {
        guard let urlStr = dtStreamWsUrl(baseUrl: base.absoluteString, desktopId: desktopId),
              let url = URL(string: urlStr) else {
            close()
            state = .failed("Invalid desktop stream URL")
            return
        }
        connect(
            url: url,
            origin: DevTerminalLogic.origin(of: base),
            width: width,
            height: height,
            scaleX100: scaleX100,
            client: client
        )
    }

    func connect(
        url: URL,
        origin: String?,
        width: Int,
        height: Int,
        scaleX100: Int,
        client: APIClient
    ) {
        close()
        self.width = max(320, width)
        self.height = max(240, height)
        self.scaleX100 = max(100, scaleX100)
        let host = (url.host ?? "").lowercased()
        self.isLoopbackHost = host == "127.0.0.1" || host == "localhost" || host == "::1"
        lastError = nil

        var request = URLRequest(url: url)
        client.authorize(&request)
        if let origin {
            request.setValue(origin, forHTTPHeaderField: "Origin")
        }

        let events = DesktopSocketEvents(
            opened: { [weak self] task in Task { @MainActor in self?.opened(task) } },
            closed: { [weak self] task in Task { @MainActor in self?.closed(task) } }
        )
        let config = URLSessionConfiguration.ephemeral
        config.httpShouldSetCookies = false
        config.httpCookieStorage = nil
        let session = URLSession(configuration: config, delegate: events, delegateQueue: nil)
        let task = session.webSocketTask(with: request)
        // URLSession defaults to 1 MiB per message; a full raw BGRA frame is
        // width x height x 4 at device scale (16 MB at 2560x1600).
        task.maximumMessageSize = Self.maxDisplayMessageSize
        self.session = session
        self.task = task
        state = .connecting
        task.resume()
        receiving = Task { [weak self] in await self?.receiveLoop(task: task) }
    }

    func capturePngData() -> Data? {
        try? decoder.framebufferPng()
    }

    func close() {
        receiving?.cancel()
        receiving = nil
        pinging?.cancel()
        pinging = nil
        audioPlayer.stop()
        task?.cancel(with: .normalClosure, reason: nil)
        task = nil
        session?.invalidateAndCancel()
        session = nil
        pendingPings.removeAll()
        frameTimes.removeAll()
        latencyMs = nil
        fps = 0
        state = .disconnected
    }

    func sendResize(width: Int, height: Int, scaleX100: Int) {
        let w = UInt32(max(320, min(width, 4096)))
        let h = UInt32(max(240, min(height, 4096)))
        let s = UInt16(max(100, min(scaleX100, 300)))
        sendBinary(dtEncodeResize(width: w, height: h, scaleX100: s))
    }

    func sendPointerMove(x: Int, y: Int, extentW: Int, extentH: Int) {
        let px = UInt32(max(0, min(x, max(1, extentW))))
        let py = UInt32(max(0, min(y, max(1, extentH))))
        sendBinary(
            dtEncodePointerMove(
                x: px,
                y: py,
                extentW: UInt32(max(1, extentW)),
                extentH: UInt32(max(1, extentH))
            )
        )
    }

    func sendPointerButton(evdevButton: UInt32, pressed: Bool) {
        sendBinary(dtEncodePointerButton(button: evdevButton, pressed: pressed))
    }

    func sendPointerScroll(vertical: Bool, delta120: Int32) {
        guard delta120 != 0 else { return }
        sendBinary(dtEncodePointerScroll(vertical: vertical, delta120: delta120))
    }

    func sendKey(macosKeyCode: UInt16, pressed: Bool) {
        guard let bytes = dtEncodeKeyEvent(macosKeycode: macosKeyCode, pressed: pressed) else { return }
        sendBinary(bytes)
    }

    func sendModifiers(shift: Bool, capsLock: Bool, control: Bool, option: Bool, command: Bool) {
        let depressed = dtMacosModifiersToXkb(
            shift: shift,
            capsLock: capsLock,
            control: control,
            option: option,
            command: command
        )
        sendBinary(dtEncodeModifiers(depressed: depressed, latched: 0, locked: capsLock ? 2 : 0, group: 0))
    }

    func syncHostClipboardIfChanged() {
        guard state == .connected,
              let text = NSPasteboard.general.string(forType: .string),
              !text.isEmpty,
              text != lastSentClipboard,
              text != lastReceivedClipboard else { return }
        lastSentClipboard = text
        sendBinary(dtEncodeClipboardSet(mimeType: "text/plain;charset=utf-8", data: Data(text.utf8)))
    }

    func requestKeyframe() {
        sendBinary(dtEncodeRequestKeyframe())
    }

    private func sendBinary(_ data: Data) {
        guard state == .connected, let task, !data.isEmpty else { return }
        task.send(.data(data)) { [weak self] error in
            if let error {
                Task { @MainActor in
                    self?.lastError = error.localizedDescription
                }
            }
        }
    }

    private func opened(_ task: URLSessionWebSocketTask) {
        guard task === self.task else { return }
        state = .connected
        let hello = dtEncodeClientHelloWithOptions(
            width: UInt32(width),
            height: UInt32(height),
            scaleX100: UInt16(scaleX100),
            preferredEncoding: codecPreference.wireCode(isLoopback: isLoopbackHost),
            enableAudio: !audioMuted
        )
        sendBinary(hello)
        sendBinary(dtEncodeRequestKeyframe())
        startPingLoop()
    }

    private func closed(_ task: URLSessionWebSocketTask) {
        guard task === self.task else { return }
        receiving?.cancel()
        receiving = nil
        pinging?.cancel()
        pinging = nil
        audioPlayer.stop()
        self.task = nil
        session?.finishTasksAndInvalidate()
        session = nil
        if case .failed = state { return }
        state = .disconnected
    }

    private func startPingLoop() {
        pinging?.cancel()
        pinging = Task { [weak self] in
            while !Task.isCancelled {
                guard let self, self.state == .connected else { return }
                let cutoff = ContinuousClock.now - .seconds(1)
                self.frameTimes.removeAll { $0 < cutoff }
                self.fps = Double(self.frameTimes.count)
                let nonce = self.nextNonce
                self.nextNonce &+= 1
                self.pendingPings[nonce] = ContinuousClock.now
                self.sendBinary(dtEncodePing(nonce: nonce))
                try? await Task.sleep(for: .seconds(2))
            }
        }
    }

    private func receiveLoop(task: URLSessionWebSocketTask) async {
        while !Task.isCancelled {
            let msg: URLSessionWebSocketTask.Message
            do {
                msg = try await task.receive()
            } catch {
                if task === self.task && state != .disconnected {
                    lastError = error.localizedDescription
                }
                closed(task)
                return
            }
            guard task === self.task else { return }
            if case .data(let data) = msg {
                handleServerFrame(data)
            }
        }
    }

    private func handleServerFrame(_ data: Data) {
        do {
            let event = try decoder.applyServerFrame(raw: data)
            switch event {
            case .serverHello(_, let w, let h, let scale, _):
                width = Int(w)
                height = Int(h)
                scaleX100 = Int(scale)
                lastError = nil
            case .frameUpdated(_, _, let w, let h, let scale, let dirtyRects, let resized):
                width = Int(w)
                height = Int(h)
                scaleX100 = Int(scale)
                lastError = nil
                recordFpsSample()
                for observer in frameObservers.values {
                    observer(dirtyRects, resized)
                }
            case .clipboard(let mime, let payload):
                if mime.hasPrefix("text/"), let text = String(data: payload, encoding: .utf8) {
                    lastReceivedClipboard = text
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(text, forType: .string)
                }
            case .audioPacket(_, let sampleRate, let channels, let codec, let payload):
                if codec == 1 && !audioMuted {
                    audioPlayer.enqueuePcmS16Le(
                        data: payload,
                        sampleRate: Double(sampleRate),
                        channels: AVAudioChannelCount(channels)
                    )
                }
            case .pong(let nonce, _):
                if let sent = pendingPings.removeValue(forKey: nonce) {
                    let elapsed = sent.duration(to: ContinuousClock.now)
                    let ms = Double(elapsed.components.seconds) * 1000.0
                        + Double(elapsed.components.attoseconds) / 1e15
                    latencyMs = (ms * 10).rounded() / 10
                }
            case .errorNotice(_, let message):
                lastError = message
            case .ignored:
                break
            }
        } catch {
            lastError = error.localizedDescription
        }
    }

    private func recordFpsSample() {
        let now = ContinuousClock.now
        frameTimes.append(now)
        let cutoff = now - .seconds(1)
        frameTimes.removeAll { $0 < cutoff }
        fps = Double(frameTimes.count)
    }
}

private final class DesktopSocketEvents: NSObject, URLSessionWebSocketDelegate, Sendable {
    let opened: @Sendable (URLSessionWebSocketTask) -> Void
    let closed: @Sendable (URLSessionWebSocketTask) -> Void

    init(
        opened: @escaping @Sendable (URLSessionWebSocketTask) -> Void,
        closed: @escaping @Sendable (URLSessionWebSocketTask) -> Void
    ) {
        self.opened = opened
        self.closed = closed
    }

    func urlSession(_ session: URLSession, webSocketTask: URLSessionWebSocketTask, didOpenWithProtocol protocol: String?) {
        opened(webSocketTask)
    }

    func urlSession(_ session: URLSession, webSocketTask: URLSessionWebSocketTask, didCloseWith closeCode: URLSessionWebSocketTask.CloseCode, reason: Data?) {
        closed(webSocketTask)
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: (any Error)?) {
        if let socket = task as? URLSessionWebSocketTask { closed(socket) }
    }
}
