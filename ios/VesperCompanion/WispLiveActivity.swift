import ActivityKit
import Foundation
import OSLog

@MainActor
enum WispLiveActivity {
    private static let logger = Logger(subsystem: "com.liamphmurphy.vesper.companion", category: "WispLiveActivity")

    static func reconcile(_ snapshot: WispWatchSnapshot?) async {
        let activities = Activity<WispActivityAttributes>.activities
        guard let snapshot, snapshot.checking > 0 || snapshot.needsYou > 0 else {
            for activity in activities { await activity.end(nil, dismissalPolicy: .immediate) }
            return
        }
        let content = ActivityContent(
            state: WispActivityAttributes.ContentState(checking: snapshot.checking, needsYou: snapshot.needsYou),
            staleDate: snapshot.checkedAt.addingTimeInterval(300)
        )
        if let current = activities.first {
            await current.update(content)
            for duplicate in activities.dropFirst() { await duplicate.end(nil, dismissalPolicy: .immediate) }
        } else if ActivityAuthorizationInfo().areActivitiesEnabled {
            do {
                _ = try Activity.request(attributes: WispActivityAttributes(), content: content, pushType: nil)
            } catch {
                logger.debug("Could not start background task status activity: \(error.localizedDescription, privacy: .public)")
            }
        }
    }
}
