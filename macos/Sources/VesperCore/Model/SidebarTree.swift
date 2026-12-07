import Foundation
import VesperClient

/// One group in the sidebar's Apps menu.
public struct AppsMenuSection: Equatable, Sendable {
    public let title: String
    public let apps: [ShellApp]

    public init(title: String, apps: [ShellApp]) { self.title = title; self.apps = apps }
}

/// Pure visibility and ancestor lookup for `NavModel` trees, shared by the native sidebar's
/// selection binding, scroll-to-selection target, and stale-override cleanup.
/// Backed by the Rust core (`shell/nav/sidebar_tree.rs`).
public enum SidebarTree {
    private static func flatten(_ nav: NavModel) -> (sections: [ShNavSidebarSection], nodes: [ShNavSidebarNode]) {
        var nodes: [ShNavSidebarNode] = []

        func encode(_ item: NavItem) -> UInt32 {
            let childIndices = (item.children ?? []).map(encode)
            let idx = UInt32(nodes.count)
            nodes.append(ShNavSidebarNode(
                id: item.id,
                expanded: item.expanded ?? false,
                children: childIndices
            ))
            return idx
        }

        let sections = nav.sections.map { section in
            ShNavSidebarSection(
                id: section.id,
                collapsed: section.collapsed ?? false,
                roots: section.items.map(encode)
            )
        }
        return (sections, nodes)
    }

    /// True when `id` exists in `nav` and both its containing section and every ancestor folder
    /// are currently expanded (taking local overrides into account).
    public static func isVisible(
        _ id: String,
        in nav: NavModel,
        expandedOverrides: [String: Bool] = [:],
        collapsedOverrides: [String: Bool] = [:]
    ) -> Bool {
        let (sections, nodes) = flatten(nav)
        return shNavSidebarIsVisible(
            targetId: id,
            sections: sections,
            nodes: nodes,
            expandedOverrides: expandedOverrides,
            collapsedOverrides: collapsedOverrides
        )
    }

    /// The section id and ancestor folder item ids that wrap `id`, or `nil` when `id` isn't in `nav`.
    public static func path(to id: String, in nav: NavModel) -> (sectionId: String, ancestors: [String])? {
        let (sections, nodes) = flatten(nav)
        guard let result = shNavSidebarPath(targetId: id, sections: sections, nodes: nodes) else {
            return nil
        }
        return (result.sectionId, result.ancestors)
    }

    /// The Apps menu's groups, in order: the person's own apps (ids `app:…`), then the tools (`tool:…`).
    /// The page sends them as one flat list; an empty group is left out rather than shown as a bare header.
    public static func appsMenuSections(_ apps: [ShellApp]) -> [AppsMenuSection] {
        shNavSidebarAppsMenuGroups(appIds: apps.map(\.id)).map { group in
            AppsMenuSection(
                title: group.title,
                apps: group.indices.compactMap { idx in
                    let i = Int(idx)
                    return i < apps.count ? apps[i] : nil
                }
            )
        }
    }

    public enum AreaClickOutcome: Equatable, Sendable {
        case navigate(String)
        case openInNewTab(String)
        case showAppsMenu
    }

    /// What clicking a left-sidebar area button does: ⌘-click always opens in a new tab;
    /// clicking Apps opens its menu when custom apps or tools exist, else navigates to `/apps`.
    public static func areaClick(
        href: String,
        isAppsButton: Bool = false,
        hasApps: Bool = false,
        commandClick: Bool
    ) -> AreaClickOutcome {
        switch shNavSidebarAreaClick(
            href: href,
            isAppsButton: isAppsButton,
            hasApps: hasApps,
            commandClick: commandClick
        ) {
        case .navigate(let h): .navigate(h)
        case .openInNewTab(let h): .openInNewTab(h)
        case .showAppsMenu: .showAppsMenu
        }
    }
}
