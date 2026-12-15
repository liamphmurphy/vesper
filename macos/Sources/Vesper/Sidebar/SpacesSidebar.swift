import SwiftUI
import VesperCore

/// The sidebar uses the same navigator when a space's chat owns the window.
struct SpacesSidebar: View {
    let nav: NavModel
    let state: ShellState
    let send: (NativeCommand) -> Void
    let openInNewTab: (String) -> Void
    @Environment(\.vesperTheme) private var theme
    @State private var search = ""
    @AppStorage("spaces.pinnedIDs") private var pinnedIDs = ""

    // Space IDs are UUIDs. Keeping the nav IDs here also lets us use the same
    // selection and command routing as the rest of the sidebar.
    private var pins: Set<String> {
        Set(pinnedIDs.split(separator: ",").map(String.init))
    }

    static func sections(in nav: NavModel, pins: Set<String>, search: String) -> [NavSection] {
        let query = search.trimmingCharacters(in: .whitespacesAndNewlines)
        func matches(_ item: NavItem) -> Bool {
            query.isEmpty || item.title.localizedStandardContains(query)
                || item.subtitle?.localizedStandardContains(query) == true
        }
        let spaces = nav.sections.first { $0.id == "spaces" }?.items ?? []
        let visible = spaces.filter(matches)
        let activeRows = spaces.flatMap { $0.children ?? [] }
        let recent = nav.sections.first { $0.id == "recent" }?.items ?? activeRows
        let groups = [
            NavSection(id: "pinned", title: "Pinned", items: visible.filter { pins.contains($0.id) }),
            NavSection(id: "other", title: spaces.contains { pins.contains($0.id) } ? "Other spaces" : "Your spaces", items: visible.filter { !pins.contains($0.id) }),
            NavSection(id: "recent", title: "Recent chats", items: recent.filter(matches)),
        ]
        return groups.filter { !$0.items.isEmpty }
    }

    var body: some View {
        let p = theme.palette
        let sections = Self.sections(in: nav, pins: pins, search: search)
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("Spaces").font(theme.scaledFont(size: 21, weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer()
                Button {
                    send(.navAction(navigatorId: nav.id, actionId: SpacesLogic.newSpaceAction))
                } label: {
                    Image(systemName: "plus").frame(width: 24, height: 24)
                }
                .buttonStyle(.borderless)
                .help("New space")
                .accessibilityLabel("New space")
            }
            .padding(.horizontal, 12)
            TextField("Search spaces", text: $search)
                .textFieldStyle(.roundedBorder)
                .padding(.horizontal, 12)
                .onExitCommand { search = "" }
            ScrollViewReader { proxy in
                List(selection: selection) {
                    HStack(spacing: 6) {
                        Image(systemName: "square.grid.2x2").frame(width: 20)
                        Text("All spaces")
                    }
                        .foregroundStyle(nav.selectedId == "all" ? Color.white : p.text)
                        .id("all")
                        .tag("all")
                        .simultaneousGesture(TapGesture().modifiers(.command).onEnded { activate("all", newTab: true) })
                        .contextMenu {
                            Button("Open in New Tab") { openInNewTab("/spaces") }
                        }
                    ForEach(sections) { section in
                        Section {
                            ForEach(section.items) { item in
                                NavRowLabel(item: item, isSelected: nav.selectedId == item.id)
                                    .contentShape(Rectangle())
                                    .id(item.id)
                                    .tag(item.id)
                                    .simultaneousGesture(TapGesture().modifiers(.command).onEnded {
                                        activate(item.id, newTab: true)
                                    })
                                    .contextMenu { menu(for: item) }
                            }
                        } header: {
                            Text(section.title ?? "")
                                .font(theme.scaledFont(size: 11, weight: .semibold))
                                .foregroundStyle(p.secondaryText)
                        }
                    }
                    if sections.isEmpty {
                        Text(search.isEmpty ? "No spaces yet" : "No matches")
                            .foregroundStyle(p.secondaryText)
                            .selectionDisabled()
                    }
                    // NSOutlineView otherwise suppresses selection in its final section.
                    Section { Color.clear.frame(height: 1).selectionDisabled().accessibilityHidden(true) }
                }
                .listStyle(.sidebar)
                .environment(\.defaultMinListRowHeight, 30 * theme.typeScale)
                .task(id: nav.selectedId) {
                    guard let selected = nav.selectedId, !state.recentlyActivated(selected) else { return }
                    proxy.scrollTo(selected, anchor: .center)
                }
            }
        }
        .padding(.top, 6)
    }

    private var selection: Binding<String?> {
        Binding(get: { nav.selectedId }, set: { id in
            guard let id else { return }
            activate(id, newTab: SidebarView.isCommandClick())
        })
    }

    private func activate(_ id: String, newTab: Bool) {
        if newTab && state.recentlyActivated(id) { return }
        state.noteActivate(id)
        if id == "all" {
            if newTab { openInNewTab("/spaces") } else { send(.navigate(path: "/spaces")) }
        } else {
            send(.navActivate(navigatorId: nav.id, itemId: id, newTab: newTab))
        }
    }

    @ViewBuilder
    private func menu(for item: NavItem) -> some View {
        if item.id.hasPrefix(SpacesLogic.spacePrefix) {
            let pinned = pins.contains(item.id)
            Button(pinned ? "Unpin space" : "Pin space", systemImage: pinned ? "pin.slash" : "pin") {
                var updated = pins
                if pinned { updated.remove(item.id) } else { updated.insert(item.id) }
                pinnedIDs = updated.sorted().joined(separator: ",")
            }
        }
        if let href = item.href {
            Button("Open in New Tab") { openInNewTab(href) }
        }
    }
}
