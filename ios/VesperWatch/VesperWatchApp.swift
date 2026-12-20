import SwiftUI

@main
struct VesperWatchApp: App {
    @State private var connection = WispWatchConnection()
    @Environment(\.scenePhase) private var scenePhase

    var body: some Scene {
        WindowGroup {
            NavigationStack {
                List {
                    TimelineView(.periodic(from: .now, by: 60)) { context in
                        if let status = connection.status, status.isCurrent(at: context.date) {
                            if status.needsYou > 0 {
                                Label("\(status.needsYou) need review", systemImage: "hand.raised")
                            } else if status.checking > 0 {
                                Label("\(status.checking) checking", systemImage: "flame")
                            } else {
                                Label("All caught up", systemImage: "checkmark")
                            }
                        } else {
                            Label("Status needs refresh", systemImage: "arrow.clockwise")
                        }
                    }
                    if connection.busy { ProgressView() }
                    if let error = connection.error {
                        Text(error).font(.footnote).foregroundStyle(.secondary)
                    } else if connection.loaded, connection.decisions.isEmpty,
                              (connection.status?.needsYou ?? 0) > 0 {
                        Text("Open Needs You on iPhone for the remaining decisions.")
                            .font(.footnote).foregroundStyle(.secondary)
                    }
                    ForEach(connection.decisions) { decision in
                        NavigationLink {
                            WispWatchReview(connection: connection, decision: decision)
                        } label: {
                            Text(decision.title)
                        }
                    }
                    NavigationLink("New Wisp") {
                        WispWatchDraft(connection: connection)
                    }
                    Button("Refresh", systemImage: "arrow.clockwise") { connection.refresh() }
                        .disabled(connection.busy)
                }
                .navigationTitle("Wisps")
            }
            .task { connection.activate() }
            .onChange(of: scenePhase) { _, phase in
                if phase == .active && connection.reachable { connection.refresh() }
            }
        }
    }
}

private struct WispWatchDraft: View {
    @Bindable var connection: WispWatchConnection

    var body: some View {
        List {
            TextField("Describe an errand", text: $connection.prompt)
                .disabled(connection.busy)
            if connection.draftOpened && connection.prompt.isEmpty {
                Text("Continue in Vesper on iPhone to review and release.")
            } else {
                Button("Send to iPhone") { connection.handOffDraft() }
                    .disabled(connection.busy || connection.prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                if connection.busy { ProgressView() }
                if let error = connection.error { Text(error).font(.footnote) }
            }
        }
        .navigationTitle("New Wisp")
    }
}

private struct WispWatchReview: View {
    let connection: WispWatchConnection
    let decision: WispWatchDecision
    @State private var confirmApproval = false

    var body: some View {
        List {
            Text(decision.summary)
            if let name = decision.requestedBy, !name.isEmpty {
                Text(name).font(.footnote).foregroundStyle(.secondary)
            }
            if let error = connection.error {
                Text(error).font(.footnote)
                Button("Refresh") { connection.refresh() }.disabled(connection.busy)
            } else if !connection.decisions.contains(decision) {
                if connection.decisions.contains(where: { $0.id == decision.id }) {
                    Text("This request changed. Go back to review the latest version.")
                        .foregroundStyle(.secondary)
                } else {
                    Text("This decision is no longer pending.")
                        .foregroundStyle(.secondary)
                }
            } else {
                Button("Approve") { confirmApproval = true }
                    .disabled(connection.busy || !connection.reachable)
                Button("Decline", role: .destructive) { connection.decide(decision, .decline) }
                    .disabled(connection.busy || !connection.reachable)
            }
            if connection.busy { ProgressView() }
        }
        .navigationTitle(decision.title)
        .confirmationDialog("Approve this action?", isPresented: $confirmApproval) {
            Button("Approve") { connection.decide(decision, .approve) }
        }
    }
}
