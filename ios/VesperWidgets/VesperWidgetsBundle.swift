import SwiftUI
import WidgetKit

@main
struct VesperWidgetsBundle: WidgetBundle {
    var body: some Widget {
        AgentRunLiveActivityWidget()
        WispLiveActivityWidget()
    }
}
