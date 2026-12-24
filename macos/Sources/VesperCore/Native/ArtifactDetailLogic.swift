import Foundation
import VesperClient

/// Pure geometry, routing and file-classification rules for `/artifacts/:id` and
/// `/artifacts/:id/review`. Backed by Rust core (`shell/workspace/artifact_detail.rs`).
public enum ArtifactDetailLogic {
    public static let minScale: Double = 0.05
    public static let maxScale: Double = 8.0

    // MARK: - Sidebar NavModel

    public static let navId = "artifact-detail"
    public static let backToLibraryAction = "back-library"

    public static func navModel(
        artifact: API.Artifact?,
        selectedVersionId: String?,
        backlinks: API.Backlinks? = nil
    ) -> NavModel {
        let title = artifact.map { klLibraryArtifactTitle(title: $0.title, displayId: $0.displayId) } ?? "Artifact"
        let versionInputs: [ShWsArtifactNavVersionInput] = artifact?.versions.map { v in
            ShWsArtifactNavVersionInput(
                id: v.id,
                seq: Int64(v.seq),
                label: v.label,
                note: v.note,
                reviewState: v.review?.state.rawValue,
                isCurrent: v.id == artifact?.currentVersion.id
            )
        } ?? []
        let backlinkInputs: [ShWsArtifactNavBacklinkInput] = (backlinks?.linked ?? []).map { m in
            ShWsArtifactNavBacklinkInput(href: m.source.href, title: m.source.title, displayId: m.source.displayId)
        }

        let built = shWsArtifactBuildNavModel(
            hasArtifact: artifact != nil,
            title: title,
            currentVersionId: artifact?.currentVersion.id,
            selectedVersionId: selectedVersionId,
            versions: versionInputs,
            backlinks: backlinkInputs
        )

        let sections = built.sections.map { sec in
            NavSection(
                id: sec.id,
                title: sec.title,
                items: sec.items.map { item in
                    NavItem(
                        id: item.id,
                        title: item.title,
                        subtitle: item.subtitle,
                        icon: item.icon,
                        status: item.statusTone.flatMap(Tone.init(rawValue:)),
                        trailing: item.trailing,
                        href: item.href
                    )
                },
                badge: sec.badgeText.map { NavBadge(text: $0) },
                emptyText: sec.emptyText
            )
        }
        return NavModel(
            id: built.id,
            title: built.title,
            actions: [NavAction(id: backToLibraryAction, label: "Back to Library", icon: "chevl")],
            sections: sections,
            selectedId: built.selectedId
        )
    }

    public typealias NavActionResult = ShWsArtifactNavAction

    public static func navAction(for command: NativeCommand) -> NavActionResult? {
        switch command {
        case .navAction(let nId, let actionId, _, _):
            return shWsArtifactNavAction(commandKind: "navAction", navigatorId: nId, itemOrActionId: actionId, newTab: false)
        case .navActivate(let nId, let itemId, let newTab):
            return shWsArtifactNavAction(commandKind: "navActivate", navigatorId: nId, itemOrActionId: itemId, newTab: newTab)
        default:
            return nil
        }
    }
}
