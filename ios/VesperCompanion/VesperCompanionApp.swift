import SwiftUI
import VesperCore

@main
struct VesperCompanionApp: App {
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
                await connection.start()
            }
            .onChange(of: scenePhase) { _, phase in
                if phase == .active, connection.pairedHost != nil {
                    if connection.state.isConnected {
                        connection.notifyForeground()
                    } else {
                        Task { await connection.reconnect() }
                    }
                }
            }
        }
    }
}
