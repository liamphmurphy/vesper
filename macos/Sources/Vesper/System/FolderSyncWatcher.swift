import CoreServices
import Foundation
import VesperCore

/// Watches mounted local Markdown / Obsidian folders with macOS FSEvents and
/// triggers immediate two-way Knowledge syncs when local files change.
///
/// Path filtering, binding reconciliation, debounce generation tracking, in-flight
/// gating, and echo suppression live in `vesper-client-knowledge` (`KnFolderSyncEngine`).
/// The Rust server also runs a 15-second fallback polling loop; this watcher gives
/// sub-second responsiveness when editing notes in Neovim, Obsidian, or any
/// desktop editor on macOS.
@MainActor
final class FolderSyncWatcher {
    private final class StreamBox {
        let syncId: String
        let path: String
        weak var owner: FolderSyncWatcher?
        var stream: FSEventStreamRef?

        init(syncId: String, path: String, owner: FolderSyncWatcher) {
            self.syncId = syncId
            self.path = path
            self.owner = owner
        }
    }

    private let engine = KnFolderSyncEngine.withDefaults()
    private var client: APIClient?
    private weak var store: QueryStore?
    private var activeBoxes: [String: StreamBox] = [:]
    private var debounceTasks: [String: Task<Void, Never>] = [:]
    private var refreshTask: Task<Void, Never>?

    /// Number of local folders currently watched via FSEvents.
    private(set) var watchedCount: Int = 0
    /// Notified whenever the map of watched local folder paths changes.
    var onWatchedPathsChanged: (([String: String]) -> Void)?

    /// Current watched folder paths keyed by binding ID, with `"default"` pointing at the first path.
    var watchedPaths: [String: String] {
        var map: [String: String] = [:]
        for (syncId, box) in activeBoxes {
            map[syncId] = box.path
        }
        if let first = activeBoxes.values.sorted(by: { $0.syncId < $1.syncId }).first {
            map["default"] = first.path
        }
        return map
    }

    func start(client: APIClient, store: QueryStore) {
        stop()
        self.client = client
        self.store = store
        refreshBindings()
    }

    func stop() {
        refreshTask?.cancel()
        refreshTask = nil
        for task in debounceTasks.values {
            task.cancel()
        }
        debounceTasks.removeAll()
        for box in activeBoxes.values {
            tearDown(box)
        }
        activeBoxes.removeAll()
        engine.reset()
        watchedCount = 0
        onWatchedPathsChanged?([:])
        client = nil
        store = nil
    }

    /// Reloads the list of mounted folders from the API and reconciles active FSEvent streams.
    func refreshBindings() {
        guard let client else { return }
        refreshTask?.cancel()
        refreshTask = Task { @MainActor [weak self] in
            guard let self else { return }
            do {
                let res = try await apiFolderSyncList(
                    config: client.rustSessionConfig,
                    transport: client.asRustTransport()
                )
                guard !Task.isCancelled else { return }
                self.reconcile(syncs: res.syncs)
            } catch {
                // Non-fatal: the server's 15s polling loop remains active.
            }
        }
    }

    /// Reconciles active FSEvent streams against the latest folder sync bindings.
    func reconcile(syncs: [ApiKnowledgeFolderSync]) {
        reconcile(bindings: syncs.map {
            KnFolderSyncBinding(id: $0.id, localPath: $0.localPath, enabled: $0.enabled)
        })
    }

    func reconcile(syncs: [KnowledgeFolderSync]) {
        reconcile(bindings: syncs.map {
            KnFolderSyncBinding(id: $0.id, localPath: $0.localPath, enabled: $0.enabled)
        })
    }

    private func reconcile(bindings desired: [KnFolderSyncBinding]) {
        let plan = engine.reconcile(desired: desired)

        for id in plan.stopIds {
            if let box = activeBoxes.removeValue(forKey: id) {
                tearDown(box)
            }
            debounceTasks[id]?.cancel()
            debounceTasks.removeValue(forKey: id)
        }

        for binding in plan.startBindings {
            var isDir: ObjCBool = false
            guard FileManager.default.fileExists(atPath: binding.localPath, isDirectory: &isDir),
                  isDir.boolValue
            else {
                continue
            }
            if let box = makeStream(syncId: binding.id, path: binding.localPath) {
                activeBoxes[binding.id] = box
                engine.markStarted(syncId: binding.id, localPath: binding.localPath)
            }
        }

        watchedCount = Int(engine.watchedCount())
        onWatchedPathsChanged?(watchedPaths)
    }

    private func makeStream(syncId: String, path: String) -> StreamBox? {
        let box = StreamBox(syncId: syncId, path: path, owner: self)
        let unmanaged = Unmanaged.passUnretained(box).toOpaque()
        var context = FSEventStreamContext(
            version: 0,
            info: unmanaged,
            retain: nil,
            release: nil,
            copyDescription: nil
        )
        let callback: FSEventStreamCallback = { _, clientCallBackInfo, numEvents, eventPaths, _, _ in
            guard let info = clientCallBackInfo else { return }
            let box = Unmanaged<StreamBox>.fromOpaque(info).takeUnretainedValue()
            let cfPaths = Unmanaged<CFArray>.fromOpaque(eventPaths).takeUnretainedValue()
            var paths: [String] = []
            paths.reserveCapacity(numEvents)
            for idx in 0..<numEvents {
                if let raw = CFArrayGetValueAtIndex(cfPaths, idx) {
                    let cfStr = Unmanaged<CFString>.fromOpaque(raw).takeUnretainedValue()
                    paths.append(cfStr as String)
                }
            }
            guard !paths.isEmpty else { return }
            let syncId = box.syncId
            Task { @MainActor [weak owner = box.owner] in
                owner?.handleFSEvents(syncId: syncId, paths: paths)
            }
        }

        let paths = [path as CFString] as CFArray
        let flags = FSEventStreamCreateFlags(
            kFSEventStreamCreateFlagUseCFTypes
                | kFSEventStreamCreateFlagFileEvents
                | kFSEventStreamCreateFlagNoDefer
        )
        guard let stream = FSEventStreamCreate(
            kCFAllocatorDefault,
            callback,
            &context,
            paths,
            FSEventStreamEventId(kFSEventStreamEventIdSinceNow),
            0.35,
            flags
        ) else {
            return nil
        }

        FSEventStreamSetDispatchQueue(stream, DispatchQueue.global(qos: .utility))
        guard FSEventStreamStart(stream) else {
            FSEventStreamInvalidate(stream)
            FSEventStreamRelease(stream)
            return nil
        }
        box.stream = stream
        return box
    }

    private func tearDown(_ box: StreamBox) {
        guard let stream = box.stream else { return }
        FSEventStreamStop(stream)
        FSEventStreamInvalidate(stream)
        FSEventStreamRelease(stream)
        box.stream = nil
    }

    private func handleFSEvents(syncId: String, paths: [String]) {
        switch engine.onFsEvents(syncId: syncId, paths: paths, nowMs: Self.nowMs()) {
        case .ignore:
            return
        case let .scheduleDebounce(delayMs, generation):
            debounceTasks[syncId]?.cancel()
            debounceTasks[syncId] = Task { @MainActor [weak self] in
                try? await Task.sleep(for: .milliseconds(Int64(delayMs)))
                guard !Task.isCancelled, let self else { return }
                await self.triggerSync(syncId: syncId, generation: generation)
            }
        }
    }

    private func triggerSync(syncId: String, generation: UInt64) async {
        guard let client, engine.tryBeginSync(syncId: syncId, generation: generation) else { return }
        defer {
            engine.finishSync(syncId: syncId, nowMs: Self.nowMs())
        }
        do {
            let res = try await apiFolderSyncNow(
                config: client.rustSessionConfig,
                transport: client.asRustTransport(),
                id: syncId
            )
            if let report = res.report,
               knFolderSyncShouldInvalidate(
                   pulled: UInt64(max(0, report.pulled)),
                   pushed: UInt64(max(0, report.pushed)),
                   conflicts: UInt64(max(0, report.conflicts))
               )
            {
                store?.invalidate(KnowledgeAPI.invalidation)
            }
            if let store {
                _ = await store.refetch(FolderSyncAPI.list())
            }
        } catch {
            // Leave error reporting to the sync record itself.
        }
    }

    private static func nowMs() -> UInt64 {
        UInt64(max(0, Date().timeIntervalSince1970 * 1000))
    }

    nonisolated static func isRelevantMarkdownPath(_ rawPath: String) -> Bool {
        knFolderSyncIsRelevantPath(rawPath: rawPath)
    }
}
