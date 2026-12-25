import SwiftUI
import VesperCore

@main
struct VesperCompanionApp: App {
    @UIApplicationDelegateAdaptor(CompanionAppDelegate.self) private var appDelegate
    private let connection = CompanionServices.connection
    @State private var router = AppRouter.shared
    @Environment(\.scenePhase) private var scenePhase

    init() {
        Dusk.applyChrome()
    }

    var body: some Scene {
        WindowGroup {
            Group {
                if let preview = DesignPreview.launchView {
                    preview
                } else if connection.state == .unpaired {
                    PairingView(connection: connection)
                } else {
                    RootTabView(connection: connection, router: router)
                }
            }
            .tint(Dusk.accent)
            .onOpenURL { url in
                router.open(url: url)
            }
            .task {
                WispWatchBridge.shared.activate()
                LiveActivityManager.shared.startObserving(connection: connection)
                await connection.start()
                if connection.state.isConnected {
                    await PushNotificationManager.shared.requestAuthorizationAndRegister()
                    await PushNotificationManager.shared.syncTokenIfReady(with: connection)
                    await LiveActivityManager.shared.syncTokensIfReady(with: connection)
                    await LiveActivityManager.shared.refreshFromServer(connection: connection)
                }
            }
            .onChange(of: connection.state) { _, newState in
                if newState == .unpaired {
                    WispsStore.shared.reset()
                    router.wispDraftRequest = nil
                    Task { await WispLiveActivity.reconcile(nil) }
                    PushNotificationManager.shared.resetSyncedTokens()
                    LiveActivityManager.shared.resetSyncedTokens()
                } else if newState.isConnected {
                    Task {
                        await PushNotificationManager.shared.requestAuthorizationAndRegister()
                        await PushNotificationManager.shared.syncTokenIfReady(with: connection)
                        await LiveActivityManager.shared.syncTokensIfReady(with: connection)
                        await LiveActivityManager.shared.refreshFromServer(connection: connection)
                    }
                }
            }
            .task(id: connection.state) {
                guard connection.state.isConnected else { return }
                await WispsStore.shared.refresh(connection)
            }
            .task(id: connection.eventVersion) {
                guard connection.eventVersion > 0, connection.state.isConnected else { return }
                try? await Task.sleep(for: .milliseconds(750))
                guard !Task.isCancelled else { return }
                async let wisps: () = WispsStore.shared.refresh(connection)
                await LiveActivityManager.shared.refreshFromServer(connection: connection)
                await wisps
            }
            .onChange(of: scenePhase) { _, phase in
                if phase == .active, connection.pairedHost != nil {
                    if connection.state.isConnected {
                        connection.notifyForeground()
                        Task {
                            async let wisps: () = WispsStore.shared.refresh(connection)
                            await PushNotificationManager.shared.syncTokenIfReady(with: connection)
                            await LiveActivityManager.shared.syncTokensIfReady(with: connection)
                            await LiveActivityManager.shared.refreshFromServer(connection: connection)
                            await wisps
                        }
                    } else {
                        Task { await connection.reconnect() }
                    }
                }
            }
        }
    }
}
