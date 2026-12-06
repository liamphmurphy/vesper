import SwiftUI
import VesperCore

@main
struct VesperCompanionApp: App {
    @UIApplicationDelegateAdaptor(CompanionAppDelegate.self) private var appDelegate
    private let connection = CompanionServices.connection
    @State private var router = AppRouter.shared
    @Environment(\.scenePhase) private var scenePhase

    var body: some Scene {
        WindowGroup {
            Group {
                if connection.state == .unpaired {
                    PairingView(connection: connection)
                } else {
                    RootTabView(connection: connection, router: router)
                }
            }
            .onOpenURL { url in
                router.open(url: url)
            }
            .task {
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
            .task(id: connection.eventVersion) {
                guard connection.eventVersion > 0, connection.state.isConnected else { return }
                try? await Task.sleep(for: .milliseconds(750))
                guard !Task.isCancelled else { return }
                await LiveActivityManager.shared.refreshFromServer(connection: connection)
            }
            .onChange(of: scenePhase) { _, phase in
                if phase == .active, connection.pairedHost != nil {
                    if connection.state.isConnected {
                        connection.notifyForeground()
                        Task {
                            await PushNotificationManager.shared.syncTokenIfReady(with: connection)
                            await LiveActivityManager.shared.syncTokensIfReady(with: connection)
                            await LiveActivityManager.shared.refreshFromServer(connection: connection)
                        }
                    } else {
                        Task { await connection.reconnect() }
                    }
                }
            }
        }
    }
}
