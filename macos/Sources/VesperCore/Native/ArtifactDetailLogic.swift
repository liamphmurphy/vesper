import Foundation
import VesperClient

/// Pure geometry, routing and file-classification rules for `/artifacts/:id` and
/// `/artifacts/:id/review`. Backed by Rust core (`shell/workspace/artifact_detail.rs`).
public enum ArtifactDetailLogic {
    public enum MockupZoomMode: String, Sendable, CaseIterable, Equatable {
        case fit
        case actual = "100"
        case double = "200"

        public var label: String {
            switch self {
            case .fit: "Fit"
            case .actual: "100%"
            case .double: "200%"
            }
        }
    }

    public enum MockupReviewMode: String, Sendable, CaseIterable, Equatable {
        case single
        case side
        case swipe

        public var label: String {
            switch self {
            case .single: "Single"
            case .side: "Side by side"
            case .swipe: "Swipe"
            }
        }
    }

    public enum MockupReviewTool: String, Sendable, Equatable {
        case pan
        case pin
    }

    public struct MockupSize: Sendable, Equatable {
        public var width: Double
        public var height: Double

        public init(width: Double, height: Double) {
            self.width = width
            self.height = height
        }

        fileprivate var rust: ShWsMockupSize { ShWsMockupSize(width: width, height: height) }
        fileprivate init(_ r: ShWsMockupSize) { self.width = r.width; self.height = r.height }
    }

    public struct MockupCamera: Sendable, Equatable {
        public var x: Double
        public var y: Double
        public var scale: Double

        public init(x: Double, y: Double, scale: Double) {
            self.x = x
            self.y = y
            self.scale = scale
        }

        fileprivate var rust: ShWsMockupCamera { ShWsMockupCamera(x: x, y: y, scale: scale) }
        fileprivate init(_ r: ShWsMockupCamera) { self.x = r.x; self.y = r.y; self.scale = r.scale }
    }

    public struct MockupFraction: Sendable, Equatable {
        public var x: Double
        public var y: Double

        public init(x: Double, y: Double) {
            self.x = x
            self.y = y
        }

        fileprivate var rust: ShWsMockupFraction { ShWsMockupFraction(x: x, y: y) }
        fileprivate init(_ r: ShWsMockupFraction) { self.x = r.x; self.y = r.y }
    }

    public static let minScale: Double = 0.05
    public static let maxScale: Double = 8.0
    public static let fitPad: Double = 32.0
    public static let zoomStep: Double = 1.25
    public static let panStep: Double = 48.0
    public static let defaultSize = MockupSize(width: 1280, height: 800)

    /// Wiki pages live at `/wiki/<path>`; `/artifacts/:id` still renders them when `?versions=1`.
    public static func wikiRedirectPath(type: API.ArtifactType, path: String?, showVersions: Bool) -> String? {
        shWsArtifactWikiRedirectPath(artifactType: type.rawValue, path: path, showVersions: showVersions)
    }

    public static func contentPath(artifactId: String, versionId: String, download: Bool = false) -> String {
        shWsArtifactContentPath(artifactId: artifactId, versionId: versionId, download: download)
    }

    public static func isImage(contentType: String) -> Bool {
        shWsArtifactIsImage(contentType: contentType)
    }

    public static func isInlineVideo(contentType: String) -> Bool {
        shWsArtifactIsInlineVideo(contentType: contentType)
    }

    public static func isPDF(contentType: String, filename: String? = nil) -> Bool {
        shWsArtifactIsPdf(contentType: contentType, filename: filename)
    }

    /// Picks the default comparison version: chosen if valid, else the version just before `primary`,
    /// else the newest other version.
    public static func compareVersion(
        primary: API.ArtifactVersion,
        versions: [API.ArtifactVersion],
        chosenId: String?
    ) -> API.ArtifactVersion? {
        let refs = versions.map { ShWsArtifactVersionRef(id: $0.id, seq: Int64($0.seq)) }
        guard let targetId = shWsArtifactCompareVersionId(
            primaryId: primary.id,
            primarySeq: Int64(primary.seq),
            versions: refs,
            chosenId: chosenId
        ) else { return nil }
        return versions.first(where: { $0.id == targetId })
    }

    // MARK: Mockup SVG geometry

    /// Extracts intrinsic dimensions from root `<svg>` width/height or `viewBox`, falling back to 1280×800.
    public static func svgSize(_ source: String) -> MockupSize {
        MockupSize(shWsArtifactSvgSize(source: source))
    }

    public static func clampScale(_ scale: Double) -> Double {
        shWsArtifactClampScale(scale: scale)
    }

    public static func fitView(drawing: MockupSize, viewport: MockupSize, pad: Double = fitPad) -> MockupCamera {
        MockupCamera(shWsArtifactFitView(drawing: drawing.rust, viewport: viewport.rust, pad: pad))
    }

    public static func actualView(drawing: MockupSize, viewport: MockupSize, pad: Double = fitPad) -> MockupCamera {
        MockupCamera(shWsArtifactActualView(drawing: drawing.rust, viewport: viewport.rust, pad: pad))
    }

    public static func zoomAt(_ camera: MockupCamera, factor: Double, px: Double, py: Double) -> MockupCamera {
        MockupCamera(shWsArtifactZoomAt(camera: camera.rust, factor: factor, px: px, py: py))
    }

    public static func panBy(_ camera: MockupCamera, dx: Double, dy: Double) -> MockupCamera {
        MockupCamera(shWsArtifactPanBy(camera: camera.rust, dx: dx, dy: dy))
    }

    public static func toFraction(camera: MockupCamera, drawing: MockupSize, px: Double, py: Double) -> MockupFraction? {
        shWsArtifactToFraction(camera: camera.rust, drawing: drawing.rust, px: px, py: py).map(MockupFraction.init)
    }

    public static func fromFraction(camera: MockupCamera, drawing: MockupSize, fraction: MockupFraction) -> (x: Double, y: Double) {
        let pt = shWsArtifactFromFraction(camera: camera.rust, drawing: drawing.rust, fraction: fraction.rust)
        return (x: pt.x, y: pt.y)
    }

    public static func round4(_ n: Double) -> Double {
        shWsArtifactRound4(n: n)
    }

    // MARK: - Sidebar NavModel

    public static let navId = "artifact-detail"
    public static let backToLibraryAction = "back-library"
    public static let versionPrefix = "ver:"
    public static let linkPrefix = "link:"

    public static func navModel(
        artifact: API.Artifact?,
        selectedVersionId: String?,
        backlinks: API.Backlinks? = nil
    ) -> NavModel {
        let title = artifact.map { LibraryLogic.artifactTitle(title: $0.title, displayId: $0.displayId) } ?? "Artifact"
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

    public enum NavActionResult: Sendable, Equatable {
        case backToLibrary
        case selectVersion(String)
        case openLink(String, newTab: Bool)
    }

    public static func navAction(for command: NativeCommand) -> NavActionResult? {
        let raw: ShWsArtifactNavAction?
        switch command {
        case .navAction(let nId, let actionId, _, _):
            raw = shWsArtifactNavAction(commandKind: "navAction", navigatorId: nId, itemOrActionId: actionId, newTab: false)
        case .navActivate(let nId, let itemId, let newTab):
            raw = shWsArtifactNavAction(commandKind: "navActivate", navigatorId: nId, itemOrActionId: itemId, newTab: newTab)
        default:
            return nil
        }
        switch raw {
        case .backToLibrary: return .backToLibrary
        case .selectVersion(let versionId): return .selectVersion(versionId)
        case .openLink(let href, let newTab): return .openLink(href, newTab: newTab)
        case nil: return nil
        }
    }
}
