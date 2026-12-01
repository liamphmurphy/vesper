import SwiftUI
import VesperCore

extension View {
    /// Acts on `AppRouter.newChatRequest` (set by the Ask a Persona intent): with a prompt it
    /// creates the chat and opens it, waiting for the connection when the app was just launched;
    /// without one it opens the New Chat sheet with the persona chosen.
    func newChatRequestHandling(router: AppRouter, connection: CompanionConnectionManager) -> some View {
        modifier(NewChatRequestHandling(router: router, connection: connection))
    }
}

private struct NewChatRequestHandling: ViewModifier {
    @Bindable var router: AppRouter
    let connection: CompanionConnectionManager

    /// Re-runs the handler when a request arrives and whenever the connection settles.
    private struct Trigger: Equatable {
        var requestId: UUID?
        var connected: Bool
        var unreachable: Bool
    }

    private struct Failure: Identifiable {
        let id = UUID()
        let request: NewChatRequest
        let message: String
    }

    @State private var sheetRequest: NewChatRequest?
    @State private var failure: Failure?
    @State private var creating = false

    private var trigger: Trigger {
        var unreachable = false
        if case .unreachable = connection.state { unreachable = true }
        return Trigger(
            requestId: router.newChatRequest?.id,
            connected: connection.apiClient != nil,
            unreachable: unreachable
        )
    }

    func body(content: Content) -> some View {
        content
            .onChange(of: trigger, initial: true) { handle() }
            .sheet(item: $sheetRequest) { request in
                NewChatSheet(connection: connection, defaultPersonaId: request.personaId) { created in
                    sheetRequest = nil
                    router.openChat(id: created.id, title: created.title)
                }
            }
            .alert(
                "Couldn't Start Chat",
                isPresented: Binding(
                    get: { failure != nil },
                    set: { if !$0 { failure = nil } }
                ),
                presenting: failure
            ) { failed in
                Button("Try Again") {
                    Task {
                        // Reconnect first, or the still-unreachable state fails the retry at once.
                        if !connection.state.isConnected { await connection.reconnect() }
                        router.newChatRequest = failed.request
                    }
                }
                Button("Cancel", role: .cancel) {}
            } message: { failed in
                Text(failed.message)
            }
    }

    private func handle() {
        guard let request = router.newChatRequest, !creating else { return }
        let prompt = request.prompt?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if prompt.isEmpty {
            router.newChatRequest = nil
            sheetRequest = request
            return
        }
        guard let client = connection.apiClient else {
            // Still connecting: the trigger changes once the connection settles.
            if case .unreachable(let message) = connection.state {
                router.newChatRequest = nil
                failure = Failure(request: request, message: message)
            }
            return
        }
        router.newChatRequest = nil
        creating = true
        Task { await create(request, prompt: prompt, client: client) }
    }

    private func create(_ request: NewChatRequest, prompt: String, client: APIClient) async {
        defer { creating = false }
        do {
            let created = try await client.send(API.createChat(body: API.NewChat(
                message: API.NewChatMessage(body: prompt),
                personaId: request.personaId
            )))
            connection.queryStore.setData(created, for: CompanionChatQueries.chat(created.id))
            router.openChat(id: created.id, title: created.title)
        } catch {
            failure = Failure(request: request, message: (error as? APIError)?.userMessage ?? error.localizedDescription)
        }
    }
}
