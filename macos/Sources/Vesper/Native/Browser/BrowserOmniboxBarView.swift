import AppKit
import SwiftUI
import VesperCore

extension BrowserScreen {
    // MARK: Slim Single-Row Omnibox Bar

    func omniboxBar(store: BrowserStore, tab: BrowserTabSession?) -> some View {
        let downloads = WebDownloads.shared
        let matchingCreds = tab.map { store.autofill.matchingCredentials(for: $0.urlString) } ?? []
        let canAutofill = tab.map {
            BrowserAutofillLogic.canAutofill(urlString: $0.urlString, hasOnlySecureContent: $0.hasOnlySecureContent)
        } ?? false
        let loadedExtensions = store.extensionHost.toolbarItems.filter { $0.isEnabled && $0.isLoaded }

        return HStack(spacing: 6) {
            // Back / Forward / Reload
            HStack(spacing: 2) {
                barIconButton("chevron.left", help: "Back (⌘[)", disabled: !(tab?.canGoBack ?? false)) {
                    tab?.goBack()
                }
                barIconButton("chevron.right", help: "Forward (⌘])", disabled: !(tab?.canGoForward ?? false)) {
                    tab?.goForward()
                }
                barIconButton(
                    (tab?.isLoading ?? false) ? "xmark" : "arrow.clockwise",
                    help: (tab?.isLoading ?? false) ? "Stop Loading" : "Reload (⌘R)",
                    disabled: !(tab?.hasLoadedPage ?? false)
                ) {
                    if tab?.isLoading == true { tab?.stopLoading() } else { tab?.reload() }
                }
            }

            // Address / Search Field
            HStack(spacing: 6) {
                Button {
                    shieldPopoverOpen.toggle()
                } label: {
                    let adBlockActive = store.isAdBlockActive(for: tab?.urlString ?? "")
                    let hits = tab?.adBlockInterventionsCount ?? 0
                    HStack(spacing: 3) {
                        Image(systemName: tab?.isPrivate == true ? "eye.slash.fill" : (adBlockActive ? "shield.lefthalf.filled" : "shield.slash"))
                            .font(.system(size: 11.5))
                            .foregroundStyle(
                                tab?.isPrivate == true
                                    ? Color.purple
                                    : (adBlockActive ? theme.palette.accent : theme.palette.tertiaryText)
                            )
                        if adBlockActive, hits > 0, tab?.isPrivate != true {
                            Text(hits > 99 ? "99+" : "\(hits)")
                                .font(.system(size: 9.5, weight: .semibold).monospacedDigit())
                                .foregroundStyle(theme.palette.accent)
                                .padding(.horizontal, 4)
                                .padding(.vertical, 0.5)
                                .background(Capsule().fill(theme.palette.accent.opacity(0.14)))
                        }
                    }
                }
                .buttonStyle(.plain)
                .hoverTooltip("Privacy, Ad-Block & Browser Settings")
                .popover(isPresented: $shieldPopoverOpen, arrowEdge: .bottom) {
                    BrowserShieldPopover(store: store, tab: tab, isPresented: $shieldPopoverOpen)
                }

                if let tab, tab.hasLoadedPage, !isEditingOmnibox {
                    siteSecurityButton(store: store, tab: tab)
                }

                if let tab, tab.isCapturingMedia, !isEditingOmnibox {
                    Button {
                        tab.stopMediaCapture()
                        store.showToast("Stopped camera & microphone access", tone: .neutral)
                    } label: {
                        HStack(spacing: 3) {
                            Circle().fill(Color.red).frame(width: 6, height: 6)
                            Image(systemName: tab.cameraCaptureState == .active ? "video.fill" : "mic.fill")
                                .font(.system(size: 9.5))
                                .foregroundStyle(.red)
                        }
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1.5)
                        .background(Capsule().fill(Color.red.opacity(0.14)))
                    }
                    .buttonStyle(.plain)
                    .hoverTooltip("Camera or microphone active — click to stop")
                }

                TextField("Search \(store.searchEngine.label) or enter website", text: $omniboxText)
                    .textFieldStyle(.plain)
                    .font(.system(size: 12.5))
                    .focused($omniboxFocused)
                    .onSubmit {
                        submitOmnibox(store: store)
                    }
                    .onExitCommand {
                        omniboxFocused = false
                        selectedSuggestionIndex = nil
                        syncOmniboxDisplay(store: store)
                    }
                    .onKeyPress(.downArrow) {
                        guard isEditingOmnibox else { return .ignored }
                        let count = currentSuggestions(store: store).count
                        guard count > 0 else { return .ignored }
                        selectedSuggestionIndex = selectedSuggestionIndex.map { ($0 + 1) % count } ?? 0
                        return .handled
                    }
                    .onKeyPress(.upArrow) {
                        guard isEditingOmnibox else { return .ignored }
                        let count = currentSuggestions(store: store).count
                        guard count > 0 else { return .ignored }
                        selectedSuggestionIndex = selectedSuggestionIndex.map { ($0 - 1 + count) % count } ?? (count - 1)
                        return .handled
                    }

                if isEditingOmnibox, !omniboxText.isEmpty {
                    Button {
                        omniboxText = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                    .buttonStyle(.plain)
                }

                if let tab, tab.hasLoadedPage, !isEditingOmnibox {
                    if abs(tab.zoom - 1.0) >= 0.05 {
                        Button("\(Int((tab.zoom * 100).rounded()))%") {
                            store.resetZoom(for: tab)
                        }
                        .buttonStyle(.plain)
                        .font(.system(size: 10.5, weight: .medium).monospacedDigit())
                        .foregroundStyle(theme.palette.secondaryText)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1.5)
                        .background(Capsule().fill(theme.palette.hover))
                        .hoverTooltip("Reset zoom (⌘0)")
                    }

                    // Knowledge Backlinks & Persistent Highlights badge
                    let backlinks = store.backlinks(for: tab.urlString)
                    let pageHighlights = store.highlights(for: tab.urlString)
                    let noteCount = backlinks.count
                    let highlightCount = pageHighlights.count
                    let hasExactBacklink = backlinks.contains(where: { $0.matchKind == .exactURL })
                    Button {
                        knowledgePopoverOpen.toggle()
                        if knowledgePopoverOpen {
                            Task { await store.refreshKnowledgeIndex(force: true) }
                        }
                    } label: {
                        HStack(spacing: 3) {
                            Image(systemName: (hasExactBacklink || highlightCount > 0) ? "book.closed.fill" : "book.closed")
                                .font(.system(size: 11))
                                .foregroundStyle(
                                    (hasExactBacklink || highlightCount > 0)
                                        ? theme.palette.accent
                                        : (noteCount > 0 ? theme.palette.secondaryText : theme.palette.tertiaryText)
                                )
                            if noteCount > 0 || highlightCount > 0 {
                                let badgeCount = noteCount + highlightCount
                                Text("\(badgeCount)")
                                    .font(.system(size: 9.5, weight: .semibold).monospacedDigit())
                                    .foregroundStyle((hasExactBacklink || highlightCount > 0) ? theme.palette.accent : theme.palette.secondaryText)
                                    .padding(.horizontal, 4)
                                    .padding(.vertical, 0.5)
                                    .background(Capsule().fill(((hasExactBacklink || highlightCount > 0) ? theme.palette.accent : theme.palette.secondaryText).opacity(0.14)))
                            }
                        }
                    }
                    .buttonStyle(.plain)
                    .hoverTooltip(
                        noteCount > 0 || highlightCount > 0
                            ? "Knowledge Backlinks (\(noteCount)) & Highlights (\(highlightCount))"
                            : "Knowledge Backlinks & Web Highlights (⌘⇧H)"
                    )
                    .popover(isPresented: $knowledgePopoverOpen, arrowEdge: .bottom) {
                        knowledgeBacklinksPopover(store: store, tab: tab)
                    }

                    // Keychain AutoFill icon
                    Button {
                        autofillPopoverOpen.toggle()
                    } label: {
                        Image(systemName: "key.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(
                                (tab.hasLoginForm || !matchingCreds.isEmpty) && canAutofill
                                    ? theme.palette.accent
                                    : theme.palette.tertiaryText
                            )
                    }
                    .buttonStyle(.plain)
                    .hoverTooltip("Keychain AutoFill & Password Generator (⌘⇧A)")
                    .popover(isPresented: $autofillPopoverOpen, arrowEdge: .bottom) {
                        autofillPopover(store: store, tab: tab)
                    }

                    Button {
                        darkModePopoverOpen.toggle()
                    } label: {
                        let dmApplied = tab.darkModeStatus == .applied
                        let dmNative = tab.darkModeStatus == .skippedNative
                        Image(systemName: dmApplied ? "moon.stars.fill" : (dmNative ? "moon.fill" : "moon.stars"))
                            .font(.system(size: 11))
                            .foregroundStyle(
                                dmApplied
                                    ? theme.palette.accent
                                    : (dmNative ? theme.palette.secondaryText : theme.palette.tertiaryText)
                            )
                    }
                    .buttonStyle(.plain)
                    .hoverTooltip(
                        tab.darkModeStatus == .applied
                            ? "Auto Dark Mode: Active (⌥⌘D)"
                            : (tab.darkModeStatus == .skippedNative
                                ? "Auto Dark Mode: Native dark site detected (⌥⌘D)"
                                : "Auto Dark Mode (⌥⌘D)")
                    )
                    .popover(isPresented: $darkModePopoverOpen, arrowEdge: .bottom) {
                        BrowserDarkModePopover(store: store, tab: tab)
                    }

                    Button {
                        Task { await tab.toggleReaderMode(darkMode: colorScheme == .dark) }
                    } label: {
                        Image(systemName: tab.isReaderMode ? "doc.plaintext.fill" : "doc.plaintext")
                            .font(.system(size: 11.5))
                            .foregroundStyle(tab.isReaderMode ? theme.palette.accent : theme.palette.tertiaryText)
                    }
                    .buttonStyle(.plain)
                    .hoverTooltip("Toggle Reader Mode (⌥⌘R)")

                    let bookmarked = store.isBookmarked(tab.urlString)
                    Button {
                        store.toggleBookmark(for: tab)
                    } label: {
                        Image(systemName: bookmarked ? "star.fill" : "star")
                            .font(.system(size: 11.5))
                            .foregroundStyle(bookmarked ? Color.yellow : theme.palette.tertiaryText)
                    }
                    .buttonStyle(.plain)
                    .hoverTooltip(bookmarked ? "Remove Bookmark" : "Bookmark Page")
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(
                RoundedRectangle(cornerRadius: 7)
                    .fill(theme.palette.surface)
                    .overlay(
                        RoundedRectangle(cornerRadius: 7)
                            .stroke(omniboxFocused ? theme.palette.accent.opacity(0.75) : theme.palette.border.opacity(0.6), lineWidth: 1)
                    )
            )

            // WebExtensions Toolbar Strip + Manager
            HStack(spacing: 3) {
                ForEach(loadedExtensions.prefix(3)) { ext in
                    Button {
                        store.extensionHost.performAction(for: ext.id)
                    } label: {
                        ZStack(alignment: .bottomTrailing) {
                            if let icon = ext.icon {
                                Image(nsImage: icon)
                                    .resizable()
                                    .interpolation(.high)
                                    .aspectRatio(contentMode: .fit)
                                    .frame(width: 15, height: 15)
                            } else {
                                Image(systemName: "puzzlepiece.extension.fill")
                                    .font(.system(size: 11.5))
                                    .foregroundStyle(theme.palette.secondaryText)
                            }
                            if !ext.badgeText.isEmpty {
                                Text(ext.badgeText.prefix(4))
                                    .font(.system(size: 7.5, weight: .bold))
                                    .foregroundStyle(.white)
                                    .padding(.horizontal, 2.5)
                                    .background(Capsule().fill(theme.palette.accent))
                                    .offset(x: 4, y: 3)
                            }
                        }
                        .frame(width: 24, height: 24)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .disabled(!ext.actionEnabled)
                    .hoverTooltip(ext.actionLabel)
                }

                Button {
                    extensionsPopoverOpen.toggle()
                } label: {
                    Image(systemName: "puzzlepiece.extension")
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(loadedExtensions.isEmpty ? theme.palette.secondaryText : theme.palette.accent)
                        .frame(width: 24, height: 24)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .hoverTooltip("WebExtensions Manager (⌘⌃E)")
                .popover(isPresented: $extensionsPopoverOpen, arrowEdge: .bottom) {
                    extensionsManagerPopover(store: store)
                }
            }
            .background(
                BrowserExtensionPopupAnchor { view in
                    store.extensionHost.popupAnchorView = view
                }
                .frame(width: 1, height: 1)
            )

            // Split View Toggle (delegates to main shell split-pane tiling)
            let shellSplit = context.window()?.isSplitActive == true
            Button {
                context.window()?.toggleHorizontalSplit()
            } label: {
                Image(systemName: shellSplit ? "rectangle.split.2x1.fill" : "rectangle.split.2x1")
                    .font(.system(size: 11.5, weight: .medium))
                    .foregroundStyle(shellSplit ? theme.palette.accent : theme.palette.secondaryText)
                    .frame(width: 22, height: 22)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .hoverTooltip(shellSplit ? "Close Split Pane (⌥⌘W)" : "Split Pane Side-by-Side (⌘D)")

            // Focus Mode Toggle
            Button {
                store.toggleFocusMode()
            } label: {
                Image(systemName: store.isFocusMode ? "arrow.down.right.and.arrow.up.left" : "arrow.up.left.and.arrow.down.right")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(store.isFocusMode ? theme.palette.accent : theme.palette.secondaryText)
                    .frame(width: 22, height: 22)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .hoverTooltip(store.isFocusMode ? "Exit Focus Mode (⌘⇧F)" : "Focus Mode — Hide Chrome (⌘⇧F)")

            // Downloads indicator (shown when downloads exist)
            if !downloads.recentDownloads.isEmpty {
                Button {
                    downloadsPopoverOpen.toggle()
                } label: {
                    Image(systemName: downloads.hasActiveDownloads ? "arrow.down.circle.fill" : "arrow.down.circle")
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(downloads.hasActiveDownloads ? theme.palette.accent : theme.palette.secondaryText)
                        .frame(width: 24, height: 24)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .hoverTooltip("Recent Downloads")
                .popover(isPresented: $downloadsPopoverOpen, arrowEdge: .bottom) {
                    downloadsPopover(downloads: downloads)
                }
            }

            // Vesper Actions: Co-Pilot, Share with Persona, Screenshot (Viewport + Region), Clip, Open in Safari
            if let tab {
                coPilotPillButton(store: store, tab: tab)
                sharePillButton(store: store, tab: tab)

                Menu {
                    Button {
                        Task { await store.screenshotToKnowledge(tab: tab) }
                    } label: {
                        Label("Screenshot to Knowledge Note", systemImage: "book")
                    }
                    Button {
                        store.beginRegionCapture(for: tab)
                    } label: {
                        Label("Capture Region Screenshot…", systemImage: "crop")
                    }
                    Button {
                        Task { await store.screenshotToChat(tab: tab) }
                    } label: {
                        Label("Screenshot to Chat…", systemImage: "bubble.left")
                    }
                    Button {
                        Task { await store.copyScreenshot(tab: tab) }
                    } label: {
                        Label("Copy Page Screenshot", systemImage: "doc.on.doc")
                    }
                    Divider()
                    Button {
                        Task { await store.saveFullPagePDF(tab: tab) }
                    } label: {
                        Label("Save Full-Page PDF…", systemImage: "doc.richtext")
                    }
                } label: {
                    Image(systemName: "camera")
                        .font(.system(size: 12))
                        .foregroundStyle(theme.palette.secondaryText)
                        .frame(width: 26, height: 26)
                        .contentShape(Rectangle())
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .disabled(!tab.hasLoadedPage)
                .hoverTooltip("Capture Page / Region Screenshot or PDF")

                Menu {
                    let clipDest = BrowserSpaceRoutingLogic.clipFolder(for: store.boundSpaceSummary(for: tab))
                    Button {
                        Task { await store.highlightSelection(in: tab, color: highlightColor) }
                    } label: {
                        Label("Highlight Selection to Knowledge (⌘⇧H)", systemImage: "highlighter")
                    }
                    Button {
                        Task { await store.clipToKnowledge(tab: tab, includeSelectionOnlyIfPresent: true) }
                    } label: {
                        Label("Clip Page / Selection › \(clipDest)", systemImage: "book")
                    }
                    Button {
                        Task { await store.saveToReadingList(tab: tab) }
                    } label: {
                        Label("Save Link to Reading List", systemImage: "bookmark")
                    }
                    Button {
                        Task { await store.copyMarkdownQuote(tab: tab) }
                    } label: {
                        Label("Copy Markdown Quote", systemImage: "text.quote")
                    }
                } label: {
                    Image(systemName: "square.and.arrow.down")
                        .font(.system(size: 12))
                        .foregroundStyle(theme.palette.secondaryText)
                        .frame(width: 26, height: 26)
                        .contentShape(Rectangle())
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .disabled(!tab.hasLoadedPage)
                .hoverTooltip("Clip to Knowledge or Save Link")

                barIconButton("safari", help: "Open in Safari (⌥⌘O)", disabled: !tab.hasLoadedPage) {
                    if let url = URL(string: tab.urlString), BrowserURLResolver.isWebURL(url) {
                        NSWorkspace.shared.open(url)
                    }
                }
            }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .background(theme.palette.background)
    }

    private func submitOmnibox(store: BrowserStore) {
        let suggestions = currentSuggestions(store: store)
        if let idx = selectedSuggestionIndex, suggestions.indices.contains(idx) {
            let picked = suggestions[idx]
            omniboxFocused = false
            selectedSuggestionIndex = nil
            if let tabId = picked.tabId {
                store.selectTab(tabId)
            } else if let url = URL(string: picked.url) {
                store.openURL(url, inNewTab: false)
            }
            return
        }
        let query = omniboxText
        omniboxFocused = false
        selectedSuggestionIndex = nil
        store.navigateActiveTab(input: query)
    }

    private func barIconButton(_ symbol: String, help: String, disabled: Bool = false, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(disabled ? theme.palette.tertiaryText.opacity(0.45) : theme.palette.secondaryText)
                .frame(width: 22, height: 22)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(disabled)
        .hoverTooltip(help)
    }

    private func siteSecurityButton(store: BrowserStore, tab: BrowserTabSession) -> some View {
        let sec = tab.connectionSecurity
        let idn = tab.hostSecurityDisplay
        let isLockdown = store.isLockdownActive(for: tab.urlString)
        return Button {
            tab.refreshCertificateSummary()
            siteSecurityPopoverOpen.toggle()
        } label: {
            HStack(spacing: 3) {
                if idn.isSuspiciousIDN {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .font(.system(size: 10))
                        .foregroundStyle(.orange)
                    Text("IDN")
                        .font(.system(size: 9.5, weight: .semibold))
                        .foregroundStyle(.orange)
                } else {
                    switch sec {
                    case .secure:
                        Image(systemName: isLockdown ? "lock.shield.fill" : "lock.fill")
                            .font(.system(size: 9.5))
                            .foregroundStyle(isLockdown ? Color.orange : theme.palette.tertiaryText)
                    case .mixedContent:
                        Image(systemName: "exclamationmark.triangle.fill")
                            .font(.system(size: 10))
                            .foregroundStyle(.orange)
                    case .insecureHTTP:
                        Image(systemName: "lock.open.fill")
                            .font(.system(size: 9.5))
                            .foregroundStyle(.red)
                        Text("Not Secure")
                            .font(.system(size: 9.5, weight: .semibold))
                            .foregroundStyle(.red)
                    case .tlsError:
                        Image(systemName: "exclamationmark.shield.fill")
                            .font(.system(size: 10))
                            .foregroundStyle(.red)
                        Text("Cert Error")
                            .font(.system(size: 9.5, weight: .semibold))
                            .foregroundStyle(.red)
                    case .localHTTP, .internalPage:
                        Image(systemName: "info.circle")
                            .font(.system(size: 9.5))
                            .foregroundStyle(theme.palette.tertiaryText)
                    }
                }
            }
            .padding(.horizontal, (sec.isWarning || idn.isSuspiciousIDN) ? 5 : 2)
            .padding(.vertical, (sec.isWarning || idn.isSuspiciousIDN) ? 1.5 : 0)
            .background(
                Group {
                    if sec == .insecureHTTP || (sec.isWarning && !idn.isSuspiciousIDN && sec != .mixedContent) {
                        Capsule().fill(Color.red.opacity(0.12))
                    } else if sec == .mixedContent || idn.isSuspiciousIDN {
                        Capsule().fill(Color.orange.opacity(0.14))
                    }
                }
            )
        }
        .buttonStyle(.plain)
        .hoverTooltip("Connection Security, Certificate & Site Permissions")
        .popover(isPresented: $siteSecurityPopoverOpen, arrowEdge: .bottom) {
            BrowserSiteSecurityPopover(store: store, tab: tab, isPresented: $siteSecurityPopoverOpen)
        }
    }

    // MARK: Omnibox Autocomplete Overlay

    private func currentSuggestions(store: BrowserStore) -> [BrowserOmniboxSuggestion] {
        let savedItems = (context.store.entry(Self.savedLinksRequest).data?.items ?? []).compactMap { item -> (id: String, title: String, url: String, site: String?)? in
            guard let url = item.url, !url.isEmpty else { return nil }
            return (item.id, item.title, url, item.site)
        }
        return BrowserTabListLogic.suggestions(
            query: omniboxText,
            openTabs: store.tabs.map(\.record),
            bookmarks: store.bookmarks,
            savedLinks: savedItems,
            history: store.history,
            limit: 8
        )
    }

    @ViewBuilder
    func omniboxSuggestionsOverlay(store: BrowserStore) -> some View {
        let suggestions = currentSuggestions(store: store)
        if !suggestions.isEmpty {
            VStack(alignment: .leading, spacing: 2) {
                ForEach(Array(suggestions.enumerated()), id: \.element.id) { idx, s in
                    let isSelected = selectedSuggestionIndex == idx
                    Button {
                        omniboxFocused = false
                        selectedSuggestionIndex = nil
                        if let tabId = s.tabId {
                            store.selectTab(tabId)
                        } else if let url = URL(string: s.url) {
                            store.openURL(url, inNewTab: false)
                        }
                    } label: {
                        HStack(spacing: 8) {
                            Image(systemName: suggestionSymbol(s.kind))
                                .font(.system(size: 11))
                                .foregroundStyle(isSelected ? theme.palette.accent : theme.palette.secondaryText)
                                .frame(width: 16)
                            VStack(alignment: .leading, spacing: 1) {
                                Text(s.title)
                                    .font(.system(size: 12, weight: .medium))
                                    .foregroundStyle(theme.palette.text)
                                    .lineLimit(1)
                                Text(s.subtitle)
                                    .font(.system(size: 10.5))
                                    .foregroundStyle(theme.palette.tertiaryText)
                                    .lineLimit(1)
                            }
                            Spacer()
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 6)
                        .background(RoundedRectangle(cornerRadius: 6).fill(isSelected ? theme.palette.selected : Color.clear))
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(6)
            .background(
                RoundedRectangle(cornerRadius: 10)
                    .fill(theme.palette.surface)
                    .shadow(color: .black.opacity(0.22), radius: 14, y: 6)
                    .overlay(RoundedRectangle(cornerRadius: 10).stroke(theme.palette.border, lineWidth: 1))
            )
            .padding(.horizontal, 48)
            .padding(.top, 4)
        }
    }

    private func suggestionSymbol(_ kind: BrowserOmniboxSuggestion.Kind) -> String {
        switch kind {
        case .openTab: "macwindow"
        case .bookmark: "star.fill"
        case .savedLink: "bookmark"
        case .history: "clock"
        }
    }

    // MARK: Start Page & Error Overlay

    func newTabStartPage(store: BrowserStore, tab: BrowserTabSession) -> some View {
        let savedItems = context.store.entry(Self.savedLinksRequest).data?.items ?? []
        let profile = store.currentRuntime
        return ScrollView {
            VStack(alignment: .leading, spacing: 24) {
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 8) {
                        Image(systemName: tab.isPrivate ? "eye.slash" : profile.icon)
                            .font(.system(size: 22))
                            .foregroundStyle(tab.isPrivate ? Color.purple : profile.color.swiftUIColor)
                        Text(tab.isPrivate ? "Private Tab" : "Vesper Browser · \(profile.name)")
                            .font(.system(size: 22, weight: .semibold))
                            .foregroundStyle(theme.palette.text)
                    }
                    Text(
                        tab.isPrivate
                            ? "Cookies, cache, history, and passwords stay out of disk. Private tabs are never shared with personas."
                            : "⌘L address bar · ⌘⌃1–9 web tabs · ⌘⌃\\ split view · ⌘⇧A Keychain AutoFill · ⌘⌃E extensions."
                    )
                    .font(.system(size: 12.5))
                    .foregroundStyle(theme.palette.secondaryText)
                }

                if !store.bookmarks.isEmpty {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("Bookmarks")
                            .font(.system(size: 12, weight: .semibold))
                            .foregroundStyle(theme.palette.secondaryText)
                        LazyVGrid(columns: [GridItem(.adaptive(minimum: 150, maximum: 220), spacing: 10)], spacing: 10) {
                            ForEach(store.bookmarks.prefix(12)) { bm in
                                startPageCard(
                                    title: bm.title,
                                    subtitle: BrowserURLResolver.displayHost(for: bm.url),
                                    favicon: BrowserFaviconCache.shared.cachedIcon(for: bm.url),
                                    symbol: "star.fill"
                                ) {
                                    if let url = URL(string: bm.url) { tab.load(url) }
                                }
                            }
                        }
                    }
                }

                if !savedItems.isEmpty {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("Saved Links")
                            .font(.system(size: 12, weight: .semibold))
                            .foregroundStyle(theme.palette.secondaryText)
                        LazyVGrid(columns: [GridItem(.adaptive(minimum: 170, maximum: 250), spacing: 10)], spacing: 10) {
                            ForEach(savedItems.prefix(9), id: \.id) { item in
                                if let raw = item.url, let url = URL(string: raw) {
                                    startPageCard(
                                        title: item.title.isEmpty ? BrowserURLResolver.displayHost(for: raw) : item.title,
                                        subtitle: item.site?.isEmpty == false ? item.site! : BrowserURLResolver.displayHost(for: raw),
                                        favicon: BrowserFaviconCache.shared.cachedIcon(for: raw),
                                        symbol: "bookmark"
                                    ) {
                                        tab.load(url)
                                    }
                                }
                            }
                        }
                    }
                }
            }
            .frame(maxWidth: 760, alignment: .leading)
            .padding(.horizontal, 36)
            .padding(.vertical, 44)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(theme.palette.background)
    }

    private func startPageCard(title: String, subtitle: String, favicon: NSImage?, symbol: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 8) {
                if let favicon {
                    Image(nsImage: favicon)
                        .resizable()
                        .aspectRatio(contentMode: .fit)
                        .frame(width: 15, height: 15)
                        .clipShape(RoundedRectangle(cornerRadius: 3))
                } else {
                    Image(systemName: symbol)
                        .font(.system(size: 12))
                        .foregroundStyle(theme.palette.accent)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(theme.palette.text)
                        .lineLimit(1)
                    Text(subtitle)
                        .font(.system(size: 10.5))
                        .foregroundStyle(theme.palette.tertiaryText)
                        .lineLimit(1)
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .background(
                RoundedRectangle(cornerRadius: 8)
                    .fill(theme.palette.surface)
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.palette.border.opacity(0.55), lineWidth: 1))
            )
        }
        .buttonStyle(.plain)
    }

    func loadErrorOverlay(error: String, tab: BrowserTabSession) -> some View {
        VStack(spacing: 12) {
            Image(systemName: "wifi.exclamationmark")
                .font(.system(size: 28))
                .foregroundStyle(theme.palette.secondaryText)
            Text("Couldn't load page")
                .font(.system(size: 15, weight: .semibold))
            Text(error)
                .font(.system(size: 12))
                .foregroundStyle(theme.palette.secondaryText)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 400)
            HStack(spacing: 10) {
                Button("Retry") { tab.reload() }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                if let url = URL(string: tab.urlString), BrowserURLResolver.isWebURL(url) {
                    Button("Open in Safari") { NSWorkspace.shared.open(url) }
                        .controlSize(.small)
                }
            }
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(theme.palette.background.opacity(0.96))
    }
}
