import PhotosUI
import SwiftUI
import UIKit

/// 3-Layer Zero-PC-Interference Pane Screen:
/// - Layer 1 (`.transcript`): Native SwiftUI Markdown + collapsible tool/diff cards (0% PC impact)
/// - Layer 2 (`.reflow`): Client-side logical-line reflow via `Flags::WRAPLINE` (0% PC impact)
/// - Layer 3 (`.metal`): Native Metal GPU grid with pinch-to-zoom Peek + explicit opt-in `SizeLease`
struct ActivePaneView: View {
    let pane: MobilePaneItem

    @EnvironmentObject private var store: MobileWorkbenchStore
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @FocusState private var composerFocused: Bool
    @State private var promptDraft: String = ""
    @State private var attachedHostPaths: [String] = []
    @State private var selectedPhotoItem: PhotosPickerItem?
    @State private var isUploadingAttachment: Bool = false

    @State private var mentionResults: [FfiFileEntry] = []
    @State private var mentionSearchTask: Task<Void, Never>?
    @State private var showTranscriptDiffSheet: Bool = false
    @State private var selectedDiffEntry: FfiTranscriptEntry?
    @State private var showRepoDiffSheet: Bool = false
    @State private var showFileBrowserSheet: Bool = false
    @State private var isImmersiveFullscreen: Bool = false
    @State private var hasInitializedOrientationMode: Bool = false
    @State private var isComposerExpanded: Bool = false
    @State private var showKeyStrip: Bool = false
    @State private var metalViewportSize: CGSize = .zero
    @State private var lastLeasedCols: UInt16 = 0
    @State private var lastLeasedRows: UInt16 = 0
    @State private var leaseResizeTask: Task<Void, Never>?

    @State private var reflowFollowBottom: Bool = true
    @State private var reflowNeedsInitialScroll: Bool = true
    @State private var reflowViewportHeight: CGFloat = 0
    @State private var reflowContentHeight: CGFloat = 0
    @State private var reflowIsUserScrolling: Bool = false
    @State private var reflowScrollTask: Task<Void, Never>?

    @State private var transcriptFollowBottom: Bool = true
    @State private var transcriptViewportHeight: CGFloat = 0
    @State private var transcriptContentHeight: CGFloat = 0
    @State private var transcriptIsUserScrolling: Bool = false
    @State private var transcriptScrollTask: Task<Void, Never>?

    private var isCompactHeight: Bool {
        verticalSizeClass == .compact
    }

    private var hasPendingComposerContent: Bool {
        !promptDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            || !attachedHostPaths.isEmpty
            || !mentionResults.isEmpty
            || isUploadingAttachment
    }

    private var showComposerBar: Bool {
        composerFocused || isComposerExpanded || isUploadingAttachment
    }

    private var showTerminalKeyStrip: Bool {
        store.renderLayer != .transcript && showKeyStrip
    }

    private var showAgentAccessoryBar: Bool {
        store.renderLayer == .transcript && composerFocused && !isCompactHeight
    }

    private var hasDockedBottomChrome: Bool {
        showComposerBar
            || showTerminalKeyStrip
            || showAgentAccessoryBar
            || livePane.agentStatus == .waiting
    }

    private var hideNavigationBar: Bool {
        isImmersiveFullscreen || (isCompactHeight && composerFocused)
    }

    private var extendContentToBottomEdge: Bool {
        !hasDockedBottomChrome
    }

    private var showFloatingDock: Bool {
        !composerFocused && (!showComposerBar || isImmersiveFullscreen)
    }

    private var metalBottomSafeInset: CGFloat {
        guard extendContentToBottomEdge else { return 0 }
        return isCompactHeight ? 18 : 30
    }

    private var bottomScrollClearance: CGFloat {
        guard showFloatingDock else { return 1 }
        if extendContentToBottomEdge {
            return isCompactHeight ? 82 : 96
        }
        return 62
    }

    private var reflowContentOverflows: Bool {
        reflowViewportHeight > 0 && reflowContentHeight > reflowViewportHeight + 2
    }

    private var transcriptContentOverflows: Bool {
        transcriptViewportHeight > 0 && transcriptContentHeight > transcriptViewportHeight + 2
    }

    private var livePane: MobilePaneItem {
        store.activePane ?? pane
    }

    private var parentTab: MobileTabItem? {
        store.tab(forPaneId: livePane.id)
    }

    private var headerPrimaryTitle: String {
        if let tabTitle = parentTab?.title, !tabTitle.isEmpty {
            return MobileDisplayFormat.abbreviateHome(tabTitle)
        }
        return MobileDisplayFormat.abbreviateHome(livePane.title)
    }

    private var headerSubtitle: String? {
        if let agent = livePane.agentName {
            let name = MobileDisplayFormat.agentDisplayName(agent)
            switch livePane.agentStatus {
            case .waiting: return "\(name) · Waiting"
            case .working: return "\(name) · Working"
            case .error: return "\(name) · Error"
            case .idle: return name
            }
        }
        if let cwd = livePane.cwd {
            let abbr = MobileDisplayFormat.abbreviateHome(cwd)
            if MobileDisplayFormat.normalizedComparablePath(abbr)
                != MobileDisplayFormat.normalizedComparablePath(headerPrimaryTitle) {
                return abbr
            }
        }
        return nil
    }

    private var headerStatusDotColor: Color? {
        guard livePane.agentName != nil else { return nil }
        return switch livePane.agentStatus {
        case .waiting: theme.warning
        case .working: theme.accent
        case .error: theme.danger
        case .idle: nil
        }
    }

    private var theme: MobileTheme {
        store.theme
    }

    var body: some View {
        VStack(spacing: 0) {
            ZStack(alignment: .bottomTrailing) {
                Group {
                    switch store.renderLayer {
                    case .transcript:
                        transcriptStreamView
                    case .reflow:
                        reflowTerminalView
                    case .metal:
                        metalLayerView
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .ignoresSafeArea(.container, edges: extendContentToBottomEdge ? .bottom : [])

                if store.showReconnectingBanner || (!store.isConnected && !store.isReconnecting) {
                    floatingConnectionPill
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                        .padding(.top, isCompactHeight ? 6 : 10)
                        .padding(.horizontal, 12)
                        .transition(.move(edge: .top).combined(with: .opacity))
                        .zIndex(20)
                }

                if showFloatingDock {
                    floatingActionDock
                        .zIndex(10)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .animation(
                .easeInOut(duration: 0.18),
                value: store.showReconnectingBanner || (!store.isConnected && !store.isReconnecting)
            )

            if livePane.agentStatus == .waiting {
                quickApprovalBar
            }

            if showComposerBar && !mentionResults.isEmpty {
                mentionSuggestionStrip
            }

            if showComposerBar && !attachedHostPaths.isEmpty {
                attachmentChipStrip
            }

            if showComposerBar {
                composerBar
            }

            if showTerminalKeyStrip {
                adaptiveKeyboardAccessoryBar
            } else if showAgentAccessoryBar {
                agentKeyboardAccessoryBar
            }
        }
        .foregroundStyle(theme.foreground)
        .background(theme.canvasBackground.ignoresSafeArea())
        .background(
            PortraitInteractivePopBridge(
                enableEdgePopWhenBarHidden: !isCompactHeight,
                disableFullScreenContentPop: store.renderLayer == .metal,
                isNavigationBarHidden: hideNavigationBar
            )
            .frame(width: 0, height: 0)
        )
        .toolbarColorScheme(theme.colorScheme, for: .navigationBar)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar(hideNavigationBar ? .hidden : .visible, for: .navigationBar)
        .toolbar {
            if isCompactHeight {
                ToolbarItem(placement: .topBarLeading) {
                    HStack(spacing: 5) {
                        if let dot = headerStatusDotColor {
                            Circle()
                                .fill(dot)
                                .frame(width: 6, height: 6)
                        }
                        Text(headerPrimaryTitle)
                            .font(.footnote.weight(.semibold))
                            .foregroundStyle(theme.foreground)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    .frame(maxWidth: 160, alignment: .leading)
                }
                ToolbarItem(placement: .principal) {
                    HStack(spacing: 6) {
                        Picker("Mode", selection: $store.renderLayer) {
                            ForEach(PaneRenderLayer.allCases) { layer in
                                Text(layer.rawValue).tag(layer)
                            }
                        }
                        .pickerStyle(.segmented)
                        .controlSize(.small)
                        .frame(width: 216)

                        if store.hasSizeLease {
                            Text("LEASE")
                                .font(.caption2.weight(.bold))
                                .padding(.horizontal, 6)
                                .padding(.vertical, 2)
                                .background(theme.warning.opacity(0.22), in: Capsule())
                                .foregroundStyle(theme.warning)
                        }
                    }
                }
                ToolbarItemGroup(placement: .topBarTrailing) {
                    if store.renderLayer == .metal {
                        Button {
                            toggleFitPhoneLease()
                        } label: {
                            Image(
                                systemName: store.hasSizeLease
                                    ? "rectangle.expand.vertical"
                                    : "rectangle.compress.vertical"
                            )
                        }
                        .tint(store.hasSizeLease ? theme.warning : theme.accent)
                        .accessibilityLabel(store.hasSizeLease ? "Release Width" : "Fit Phone")
                    }

                    if livePane.cwd != nil || !livePane.listeningPorts.isEmpty {
                        moreToolsMenu
                    }

                    Button {
                        withAnimation(.easeInOut(duration: 0.18)) {
                            isImmersiveFullscreen = true
                        }
                    } label: {
                        Image(systemName: "arrow.up.left.and.arrow.down.right")
                    }
                    .accessibilityLabel("Fullscreen")
                }
            } else {
                ToolbarItem(placement: .principal) {
                    VStack(spacing: 1) {
                        Text(headerPrimaryTitle)
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(theme.foreground)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        if let subtitle = headerSubtitle {
                            HStack(spacing: 4) {
                                if let dot = headerStatusDotColor {
                                    Circle()
                                        .fill(dot)
                                        .frame(width: 5.5, height: 5.5)
                                }
                                Text(subtitle)
                                    .font(.caption2)
                                    .foregroundStyle(theme.mutedForeground)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                            }
                        }
                    }
                }
                ToolbarItemGroup(placement: .topBarTrailing) {
                    portraitModeSwitcherMenu

                    if store.renderLayer == .metal {
                        Button {
                            toggleFitPhoneLease()
                        } label: {
                            Image(
                                systemName: store.hasSizeLease
                                    ? "rectangle.expand.vertical"
                                    : "rectangle.compress.vertical"
                            )
                        }
                        .tint(store.hasSizeLease ? theme.warning : theme.accent)
                        .accessibilityLabel(store.hasSizeLease ? "Release Width" : "Fit Phone")
                    }

                    moreToolsMenu
                }
            }
        }
        .onAppear {
            if !hasInitializedOrientationMode {
                hasInitializedOrientationMode = true
                isImmersiveFullscreen = isCompactHeight
            }
        }
        .task(id: pane.id) {
            await store.openPane(pane)
        }
        .onDisappear {
            leaseResizeTask?.cancel()
            leaseResizeTask = nil
            mentionSearchTask?.cancel()
            mentionSearchTask = nil
            store.closeActivePane()
        }
        .onChange(of: promptDraft) { _, newValue in
            updateMentionSuggestions(for: newValue)
        }
        .onChange(of: selectedPhotoItem) { _, newItem in
            guard let newItem else { return }
            Task { await handlePhotoSelection(newItem) }
        }
        .onChange(of: composerFocused) { _, focused in
            if !focused && !hasPendingComposerContent {
                withAnimation(.easeInOut(duration: 0.16)) {
                    isComposerExpanded = false
                }
            }
        }
        .onChange(of: isCompactHeight) { _, compact in
            withAnimation(.easeInOut(duration: 0.18)) {
                isImmersiveFullscreen = compact
            }
            if !composerFocused && !hasPendingComposerContent {
                isComposerExpanded = false
            }
        }
        .onChange(of: store.renderLayer) { _, layer in
            if layer == .transcript {
                showKeyStrip = false
            }
        }
        .sheet(isPresented: $showTranscriptDiffSheet) {
            if let entry = selectedDiffEntry {
                DiffReviewSheet(
                    mode: .transcriptEntry(entry),
                    onCommentToAgent: { snippet in
                        appendCommentDraft(snippet)
                    }
                )
                .environmentObject(store)
                .preferredColorScheme(theme.colorScheme)
                .tint(theme.accent)
            }
        }
        .sheet(isPresented: $showRepoDiffSheet) {
            if let cwd = livePane.cwd {
                DiffReviewSheet(
                    mode: .repository(cwd: cwd),
                    onCommentToAgent: { snippet in
                        appendCommentDraft(snippet)
                    }
                )
                .environmentObject(store)
                .preferredColorScheme(theme.colorScheme)
                .tint(theme.accent)
            }
        }
        .sheet(isPresented: $showFileBrowserSheet) {
            if let cwd = livePane.cwd {
                FileBrowserSheet(rootPath: cwd) { path in
                    let formatted = formatAgentMention(
                        agent: livePane.agentName ?? "",
                        path: path
                    )
                    if !promptDraft.isEmpty && !promptDraft.hasSuffix(" ") {
                        promptDraft.append(" ")
                    }
                    promptDraft.append(formatted + " ")
                    isComposerExpanded = true
                }
                .environmentObject(store)
                .preferredColorScheme(theme.colorScheme)
                .tint(theme.accent)
            }
        }
        .sheet(isPresented: Binding(
            get: { store.activePreviewURL != nil },
            set: { if !$0 { store.stopPreview() } }
        )) {
            if let url = store.activePreviewURL {
                WebPreviewSheet(url: url) {
                    store.stopPreview()
                }
                .preferredColorScheme(theme.colorScheme)
                .tint(theme.accent)
            }
        }
    }

    private func appendCommentDraft(_ snippet: String) {
        if !promptDraft.isEmpty && !promptDraft.hasSuffix("\n") {
            promptDraft.append("\n")
        }
        promptDraft.append(snippet)
        isComposerExpanded = true
    }

    private func updateMentionSuggestions(for draft: String) {
        mentionSearchTask?.cancel()
        mentionSearchTask = nil

        guard let cwd = livePane.cwd,
              let atIndex = draft.lastIndex(of: "@") else {
            mentionResults = []
            return
        }
        let afterAt = draft[draft.index(after: atIndex)...]
        if afterAt.contains(" ") || afterAt.contains("\n") {
            mentionResults = []
            return
        }
        let query = String(afterAt)
        guard !query.isEmpty else {
            mentionResults = []
            return
        }
        mentionSearchTask = Task {
            try? await Task.sleep(nanoseconds: 180_000_000)
            guard !Task.isCancelled else { return }
            let hits = await store.searchFiles(rootDir: cwd, query: query, limit: 8)
            guard !Task.isCancelled else { return }
            mentionResults = hits
        }
    }

    private func applyMention(_ entry: FfiFileEntry) {
        mentionSearchTask?.cancel()
        mentionSearchTask = nil
        let mentionText = formatAgentMention(agent: livePane.agentName ?? "", path: entry.path)
        if let atIndex = promptDraft.lastIndex(of: "@") {
            promptDraft.replaceSubrange(atIndex..<promptDraft.endIndex, with: mentionText + " ")
        } else {
            promptDraft.append(mentionText + " ")
        }
        mentionResults = []
    }

    private func handlePhotoSelection(_ item: PhotosPickerItem) async {
        isUploadingAttachment = true
        defer {
            isUploadingAttachment = false
            selectedPhotoItem = nil
        }
        do {
            guard let data = try await item.loadTransferable(type: Data.self) else { return }
            let uploadedPath = try await store.uploadAttachment(
                filename: "ios-\(Int(Date().timeIntervalSince1970)).jpg",
                mime: "image/jpeg",
                data: data
            )
            attachedHostPaths.append(uploadedPath)
        } catch {
            store.errorBanner = "Upload failed: \(error.localizedDescription)"
        }
    }

    private var portraitModeSwitcherMenu: some View {
        Menu {
            ForEach(PaneRenderLayer.allCases) { layer in
                Button {
                    store.renderLayer = layer
                } label: {
                    if store.renderLayer == layer {
                        Label(layer.rawValue, systemImage: "checkmark")
                    } else {
                        Label(layer.rawValue, systemImage: layerIconName(layer))
                    }
                }
            }
        } label: {
            HStack(spacing: 4) {
                if store.renderLayer == .metal && store.hasSizeLease {
                    Circle()
                        .fill(theme.warning)
                        .frame(width: 6, height: 6)
                }
                Text(store.renderLayer.rawValue)
                    .font(.caption.weight(.semibold))
                    .lineLimit(1)
                    .fixedSize()
                Image(systemName: "chevron.up.chevron.down")
                    .font(.system(size: 8.5, weight: .semibold))
                    .foregroundStyle(theme.mutedForeground)
            }
            .foregroundStyle(theme.foreground)
            .padding(.horizontal, 9)
            .padding(.vertical, 5)
            .background(
                theme.subtleSurface.opacity(theme.isDark ? 0.65 : 0.78),
                in: Capsule()
            )
        }
        .accessibilityLabel("Switch View Mode")
    }

    private var moreToolsMenu: some View {
        Menu {
            if livePane.cwd != nil {
                Button {
                    showRepoDiffSheet = true
                } label: {
                    Label("Git Diff", systemImage: "plus.forwardslash.minus")
                }
                Button {
                    showFileBrowserSheet = true
                } label: {
                    Label("Files", systemImage: "folder")
                }
            }
            if let firstPort = livePane.listeningPorts.first {
                Button {
                    Task { await store.openWebPreview(port: firstPort) }
                } label: {
                    Label("Preview :\(String(firstPort))", systemImage: "safari")
                }
            }
            if !isCompactHeight {
                if livePane.cwd != nil || !livePane.listeningPorts.isEmpty {
                    Divider()
                }
                Button {
                    withAnimation(.easeInOut(duration: 0.18)) {
                        isImmersiveFullscreen = true
                    }
                } label: {
                    Label("Fullscreen", systemImage: "arrow.up.left.and.arrow.down.right")
                }
            }
        } label: {
            Image(systemName: "ellipsis.circle")
        }
        .accessibilityLabel("More Tools")
    }

    private func layerIconName(_ layer: PaneRenderLayer) -> String {
        switch layer {
        case .transcript: return "sparkles"
        case .reflow: return "text.alignleft"
        case .metal: return "terminal"
        }
    }

    private var floatingConnectionPill: some View {
        HStack(spacing: 8) {
            if store.isReconnecting {
                ProgressView()
                    .controlSize(.mini)
                Text(store.connectionStatus)
                    .font(.caption.weight(.medium))
                    .foregroundStyle(theme.warning)
                    .lineLimit(1)
            } else {
                Image(systemName: "wifi.exclamationmark")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(theme.warning)
                Text(store.connectionStatus)
                    .font(.caption.weight(.medium))
                    .foregroundStyle(theme.warning)
                    .lineLimit(1)
                Button("Reconnect") {
                    Task {
                        await store.reconnectActiveHost(
                            reason: "Reconnecting...",
                            showBannerImmediately: true
                        )
                    }
                }
                .font(.caption2.weight(.semibold))
                .buttonStyle(.borderedProminent)
                .controlSize(.mini)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(.ultraThinMaterial, in: Capsule())
        .background(
            theme.elevatedSurface.opacity(theme.isDark ? 0.78 : 0.88),
            in: Capsule()
        )
        .overlay(
            Capsule()
                .stroke(theme.warning.opacity(0.45), lineWidth: 0.9)
        )
        .shadow(color: theme.shadowColor, radius: 6, y: 2)
    }

    // MARK: - Layer 1: Native Agent Transcript Stream (0% PC PTY impact)

    private var groupedTranscriptBlocks: [TranscriptDisplayBlock] {
        TranscriptDisplayBlock.group(store.transcriptEntries)
    }

    private var transcriptStreamView: some View {
        let blocks = groupedTranscriptBlocks
        return Group {
            if blocks.isEmpty {
                VStack(spacing: 8) {
                    if store.isLoadingTranscript {
                        ProgressView()
                            .controlSize(.small)
                    } else {
                        Image(systemName: "sparkles")
                            .font(.title2)
                            .foregroundStyle(theme.mutedForeground)
                    }
                    Text(
                        store.isLoadingTranscript
                            ? "Loading agent transcript..."
                            : "Waiting for agent transcript..."
                    )
                    .font(.subheadline)
                    .foregroundStyle(theme.mutedForeground)
                    Text("Zero interference with desktop PTY layout.")
                        .font(.caption)
                        .foregroundStyle(theme.mutedForeground.opacity(0.75))
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                .padding(.top, isCompactHeight ? 24 : 48)
                .contentShape(Rectangle())
                .onTapGesture {
                    if composerFocused { dismissKeyboard() }
                }
            } else {
                ScrollViewReader { proxy in
                    ZStack(alignment: .bottomTrailing) {
                        ScrollView {
                            LazyVStack(alignment: .leading, spacing: isCompactHeight ? 8 : 10) {
                                ForEach(Array(blocks.enumerated()), id: \.element.id) { idx, block in
                                    switch block {
                                    case .single(let entry):
                                        TranscriptEntryCard(entry: entry, theme: theme) {
                                            selectedDiffEntry = entry
                                            showTranscriptDiffSheet = true
                                        }
                                    case .activityGroup(let entries):
                                        let isLiveTail = idx == blocks.count - 1 && livePane.agentStatus == .working
                                        TranscriptActivityGroupCard(
                                            entries: entries,
                                            isLiveWorking: isLiveTail,
                                            theme: theme
                                        )
                                    }
                                }

                                Color.clear
                                    .frame(height: bottomScrollClearance)
                                    .id("transcript-bottom")
                            }
                            .padding(.horizontal, isCompactHeight ? 10 : 14)
                            .padding(.vertical, isCompactHeight ? 6 : 12)
                            .background(
                                GeometryReader { contentGeo in
                                    Color.clear
                                        .onAppear {
                                            if !usesNativeScrollGeometry {
                                                transcriptContentHeight = contentGeo.size.height
                                            }
                                        }
                                        .onChange(of: contentGeo.size.height) { _, newHeight in
                                            if !usesNativeScrollGeometry {
                                                transcriptContentHeight = newHeight
                                                if !transcriptIsUserScrolling
                                                    && transcriptFollowBottom
                                                    && transcriptContentOverflows {
                                                    scrollTranscriptToBottom(proxy, animated: false)
                                                }
                                            }
                                        }
                                }
                            )
                        }
                        .applyBottomDefaultScrollAnchor(followBottom: transcriptFollowBottom)
                        .trackScrollOverflow(
                            onMetricsChange: { metrics in
                                transcriptViewportHeight = metrics.containerHeight
                                transcriptContentHeight = metrics.contentHeight
                                if transcriptIsUserScrolling {
                                    transcriptFollowBottom = metrics.isNearBottom
                                } else if !metrics.overflows {
                                    transcriptFollowBottom = true
                                } else if transcriptFollowBottom && !metrics.isNearBottom {
                                    scrollTranscriptToBottom(proxy, animated: false, force: true)
                                }
                            },
                            onUserScrollingChange: { isUserScrolling in
                                transcriptIsUserScrolling = isUserScrolling
                                if isUserScrolling {
                                    transcriptScrollTask?.cancel()
                                }
                            },
                            onFallbackViewportHeightChange: { height in
                                transcriptViewportHeight = height
                            }
                        )
                        .scrollDismissesKeyboard(.interactively)
                        .onTapGesture {
                            if composerFocused { dismissKeyboard() }
                        }
                        .onChange(of: store.transcriptEntries.last?.seq) { _, lastSeq in
                            if lastSeq != nil,
                               !transcriptIsUserScrolling,
                               transcriptFollowBottom,
                               transcriptContentOverflows {
                                scrollTranscriptToBottom(proxy, animated: false)
                            }
                        }

                        if !transcriptFollowBottom && transcriptContentOverflows {
                            Button {
                                transcriptFollowBottom = true
                                scrollTranscriptToBottom(proxy, animated: true, force: true)
                            } label: {
                                Label("Latest", systemImage: "arrow.down")
                                    .font(.caption.weight(.semibold))
                                    .foregroundStyle(theme.foreground)
                                    .padding(.horizontal, 12)
                                    .padding(.vertical, 7)
                                    .background(theme.elevatedSurface.opacity(0.95), in: Capsule())
                                    .overlay(Capsule().stroke(theme.border, lineWidth: 1))
                                    .shadow(color: theme.shadowColor, radius: 6, y: 2)
                            }
                            .buttonStyle(.plain)
                            .padding(.trailing, 14)
                            .padding(.bottom, showFloatingDock ? (extendContentToBottomEdge ? (isCompactHeight ? 84 : 98) : 64) : 12)
                        }
                    }
                }
            }
        }
        .onAppear {
            transcriptFollowBottom = true
            Task { await store.ensureTranscriptAttached(for: livePane) }
        }
        .onDisappear {
            transcriptScrollTask?.cancel()
            transcriptScrollTask = nil
        }
        .onChange(of: store.renderLayer) { _, nextLayer in
            if nextLayer == .transcript {
                transcriptFollowBottom = true
                Task { await store.ensureTranscriptAttached(for: livePane) }
            }
        }
    }

    private func scrollTranscriptToBottom(_ proxy: ScrollViewProxy, animated: Bool, force: Bool = false) {
        guard force || transcriptContentOverflows else { return }
        let perform = {
            if animated {
                withAnimation(.easeOut(duration: 0.15)) {
                    proxy.scrollTo("transcript-bottom", anchor: .bottom)
                }
            } else {
                proxy.scrollTo("transcript-bottom", anchor: .bottom)
            }
        }
        perform()
        transcriptScrollTask?.cancel()
        transcriptScrollTask = Task { @MainActor in
            try? await Task.sleep(nanoseconds: 40_000_000)
            guard !Task.isCancelled,
                  transcriptFollowBottom,
                  !transcriptIsUserScrolling,
                  transcriptContentOverflows else {
                return
            }
            proxy.scrollTo("transcript-bottom", anchor: .bottom)
        }
    }

    // MARK: - Layer 2: Zero-PC-Impact Reflow Terminal

    private var reflowTerminalView: some View {
        Group {
            if store.reflowLines.isEmpty {
                VStack(spacing: 8) {
                    if !store.hasReceivedPaneFrame && (store.isConnected || store.isReconnecting) {
                        ProgressView()
                            .controlSize(.small)
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .contentShape(Rectangle())
                .onTapGesture {
                    if composerFocused { dismissKeyboard() }
                }
            } else {
                ScrollViewReader { proxy in
                    ZStack(alignment: .bottomTrailing) {
                        ScrollView {
                            LazyVStack(alignment: .leading, spacing: isCompactHeight ? 2 : 3) {
                                ForEach(store.reflowLines, id: \.rowIndex) { line in
                                    if isHorizontalDividerLine(line.text) {
                                        Divider()
                                            .overlay(reflowDividerColor(for: line))
                                            .padding(.vertical, isCompactHeight ? 2 : 4)
                                    } else {
                                        Text(reflowAttributedLine(line))
                                            .font(.system(size: 13, weight: .regular, design: .monospaced))
                                            .lineSpacing(isCompactHeight ? 1 : 2)
                                            .multilineTextAlignment(.leading)
                                            .fixedSize(horizontal: false, vertical: true)
                                            .textSelection(.enabled)
                                            .frame(maxWidth: .infinity, alignment: .leading)
                                    }
                                }

                                Color.clear
                                    .frame(height: bottomScrollClearance)
                                    .id("reflow-bottom")
                                    .onAppear {
                                        if !usesNativeScrollGeometry {
                                            reflowFollowBottom = true
                                            reflowNeedsInitialScroll = false
                                        }
                                    }
                                    .onDisappear {
                                        if !usesNativeScrollGeometry && !reflowNeedsInitialScroll && reflowContentOverflows {
                                            reflowFollowBottom = false
                                        }
                                    }
                            }
                            .padding(.horizontal, isCompactHeight ? 8 : 12)
                            .padding(.vertical, isCompactHeight ? 4 : 10)
                            .background(
                                GeometryReader { contentGeo in
                                    Color.clear
                                        .onAppear {
                                            if !usesNativeScrollGeometry {
                                                reflowContentHeight = contentGeo.size.height
                                            }
                                        }
                                        .onChange(of: contentGeo.size.height) { _, newHeight in
                                            if !usesNativeScrollGeometry {
                                                reflowContentHeight = newHeight
                                                if (reflowFollowBottom || reflowNeedsInitialScroll)
                                                    && reflowContentOverflows {
                                                    reflowNeedsInitialScroll = false
                                                    scrollReflowToBottom(proxy, animated: false, force: true)
                                                }
                                            }
                                        }
                                }
                            )
                        }
                        .applyBottomDefaultScrollAnchor(followBottom: reflowFollowBottom)
                        .trackScrollOverflow(
                            onMetricsChange: { metrics in
                                reflowViewportHeight = metrics.containerHeight
                                reflowContentHeight = metrics.contentHeight
                                if reflowIsUserScrolling {
                                    reflowFollowBottom = metrics.isNearBottom
                                    if !metrics.isNearBottom {
                                        reflowNeedsInitialScroll = false
                                    }
                                } else if !metrics.overflows {
                                    reflowFollowBottom = true
                                    reflowNeedsInitialScroll = false
                                } else if (reflowNeedsInitialScroll || reflowFollowBottom) && !metrics.isNearBottom {
                                    reflowNeedsInitialScroll = false
                                    scrollReflowToBottom(proxy, animated: false, force: true)
                                }
                            },
                            onUserScrollingChange: { isUserScrolling in
                                reflowIsUserScrolling = isUserScrolling
                                if isUserScrolling {
                                    reflowScrollTask?.cancel()
                                }
                            },
                            onFallbackViewportHeightChange: { height in
                                reflowViewportHeight = height
                            }
                        )
                        .scrollDismissesKeyboard(.interactively)
                        .onTapGesture {
                            if composerFocused { dismissKeyboard() }
                        }
                        .onAppear {
                            reflowFollowBottom = true
                            reflowNeedsInitialScroll = !usesNativeScrollGeometry
                            if !usesNativeScrollGeometry && reflowContentOverflows {
                                reflowNeedsInitialScroll = false
                                scrollReflowToBottom(proxy, animated: false, force: true)
                            }
                        }
                        .onDisappear {
                            reflowScrollTask?.cancel()
                            reflowScrollTask = nil
                        }
                        .onChange(of: store.renderLayer) { _, layer in
                            if layer == .reflow {
                                reflowFollowBottom = true
                                reflowNeedsInitialScroll = !usesNativeScrollGeometry
                                if reflowContentOverflows {
                                    reflowNeedsInitialScroll = false
                                    scrollReflowToBottom(proxy, animated: false, force: true)
                                }
                            }
                        }
                        .onChange(of: store.reflowRevision) { _, _ in
                            if !reflowIsUserScrolling && reflowFollowBottom && reflowContentOverflows {
                                scrollReflowToBottom(proxy, animated: false)
                            }
                        }
                        .onChange(of: store.reflowLines.count) { _, _ in
                            if !reflowIsUserScrolling && reflowFollowBottom && reflowContentOverflows {
                                scrollReflowToBottom(proxy, animated: false)
                            }
                        }

                        if !reflowFollowBottom && reflowContentOverflows && !store.reflowLines.isEmpty {
                            Button {
                                reflowFollowBottom = true
                                reflowNeedsInitialScroll = false
                                scrollReflowToBottom(proxy, animated: true, force: true)
                            } label: {
                                Label("Latest", systemImage: "arrow.down")
                                    .font(.caption.weight(.semibold))
                                    .foregroundStyle(theme.foreground)
                                    .padding(.horizontal, 12)
                                    .padding(.vertical, 7)
                                    .background(theme.elevatedSurface.opacity(0.95), in: Capsule())
                                    .overlay(Capsule().stroke(theme.border, lineWidth: 1))
                                    .shadow(color: theme.shadowColor, radius: 6, y: 2)
                            }
                            .buttonStyle(.plain)
                            .padding(.trailing, 14)
                            .padding(.bottom, showFloatingDock ? (extendContentToBottomEdge ? (isCompactHeight ? 84 : 98) : 64) : 12)
                        }
                    }
                }
            }
        }
    }

    private var usesNativeScrollGeometry: Bool {
        if #available(iOS 18.0, *) {
            return true
        }
        return false
    }

    private func scrollReflowToBottom(_ proxy: ScrollViewProxy, animated: Bool, force: Bool = false) {
        guard force || reflowContentOverflows else { return }
        let perform = {
            if animated {
                withAnimation(.easeOut(duration: 0.18)) {
                    proxy.scrollTo("reflow-bottom", anchor: .bottom)
                }
            } else {
                proxy.scrollTo("reflow-bottom", anchor: .bottom)
            }
        }
        perform()
        reflowScrollTask?.cancel()
        reflowScrollTask = Task { @MainActor in
            try? await Task.sleep(nanoseconds: 40_000_000)
            guard !Task.isCancelled,
                  reflowFollowBottom,
                  !reflowIsUserScrolling,
                  reflowContentOverflows else {
                return
            }
            proxy.scrollTo("reflow-bottom", anchor: .bottom)
        }
    }

    private func isHorizontalDividerLine(_ text: String) -> Bool {
        let trimmed = text.trimmingCharacters(in: .whitespaces)
        guard trimmed.count >= 12, let first = trimmed.first else { return false }
        let dividers: Set<Character> = ["─", "━", "═", "⎯", "╌", "╍", "┄", "┅"]
        return dividers.contains(first) && trimmed.allSatisfy { $0 == first }
    }

    private enum ReflowStyleFlag {
        static let bold: UInt16 = 1 << 0
        static let italic: UInt16 = 1 << 1
        static let underline: UInt16 = 1 << 2
        static let strikethrough: UInt16 = 1 << 3
        static let dim: UInt16 = 1 << 4
    }

    private func reflowRgbaColor(_ packed: UInt32, opacityScale: Double = 1.0) -> Color {
        let r = Double((packed >> 24) & 0xFF) / 255.0
        let g = Double((packed >> 16) & 0xFF) / 255.0
        let b = Double((packed >> 8) & 0xFF) / 255.0
        let a = (Double(packed & 0xFF) / 255.0) * opacityScale
        return Color(red: r, green: g, blue: b, opacity: a)
    }

    private func reflowDividerColor(for line: FfiReflowLine) -> Color {
        guard let first = line.spans.first else {
            return theme.divider
        }
        return reflowRgbaColor(first.fgRgba, opacityScale: 0.35)
    }

    private func reflowAttributedLine(_ line: FfiReflowLine) -> AttributedString {
        if line.spans.isEmpty {
            var plain = AttributedString(line.text.isEmpty ? " " : line.text)
            plain.font = .system(size: 13, weight: .regular, design: .monospaced)
            plain.foregroundColor = theme.foreground.opacity(0.94)
            return plain
        }

        var result = AttributedString()
        for span in line.spans where !span.text.isEmpty {
            var part = AttributedString(span.text)
            let isBold = (span.style & ReflowStyleFlag.bold) != 0
            let isItalic = (span.style & ReflowStyleFlag.italic) != 0
            let isUnderline = (span.style & ReflowStyleFlag.underline) != 0
            let isStrike = (span.style & ReflowStyleFlag.strikethrough) != 0
            let isDim = (span.style & ReflowStyleFlag.dim) != 0

            var font = Font.system(
                size: 13,
                weight: isBold ? .bold : .regular,
                design: .monospaced
            )
            if isItalic {
                font = font.italic()
            }
            part.font = font
            part.foregroundColor = reflowRgbaColor(
                span.fgRgba,
                opacityScale: isDim ? 0.55 : 1.0
            )
            if span.bgRgba != 0 {
                part.backgroundColor = reflowRgbaColor(span.bgRgba)
            }
            if isUnderline {
                part.underlineStyle = .single
            }
            if isStrike {
                part.strikethroughStyle = .single
            }
            result.append(part)
        }

        if result.characters.isEmpty {
            var blank = AttributedString(" ")
            blank.font = .system(size: 13, weight: .regular, design: .monospaced)
            return blank
        }
        return result
    }

    // MARK: - Layer 3: Native Metal GPU Grid (Peek + Opt-in SizeLease)

    private var metalLayerView: some View {
        MetalTerminalView(
            frameBytes: store.metalFrameBytes,
            theme: theme,
            bottomInsetPoints: metalBottomSafeInset,
            allowLeftEdgeBackSwipe: !isCompactHeight,
            onTap: {
                if composerFocused { dismissKeyboard() }
            },
            onScroll: { delta in
                store.scrollActivePane(delta: delta)
            }
        )
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(
            GeometryReader { geo in
                Color.clear
                    .onAppear {
                        handleMetalViewportResize(geo.size)
                    }
                    .onChange(of: geo.size) { _, newSize in
                        handleMetalViewportResize(newSize)
                    }
            }
        )
    }

    private func preferredLeaseGridSize(for viewport: CGSize) -> (cols: UInt16, rows: UInt16) {
        guard viewport.width > 40, viewport.height > 40 else {
            return isCompactHeight ? (100, 24) : (52, 34)
        }
        let usableHeight = max(80, viewport.height - metalBottomSafeInset)
        let targetCellW: CGFloat = isCompactHeight ? 7.2 : 7.4
        let targetCellH: CGFloat = targetCellW * 2.0
        let cols = Int(floor(viewport.width / targetCellW))
        let rows = Int(floor(usableHeight / targetCellH))
        return (
            UInt16(min(max(cols, 36), 160)),
            UInt16(min(max(rows, 10), 60))
        )
    }

    private func toggleFitPhoneLease() {
        if store.hasSizeLease {
            leaseResizeTask?.cancel()
            leaseResizeTask = nil
            lastLeasedCols = 0
            lastLeasedRows = 0
            store.toggleSizeLease()
        } else {
            let target = preferredLeaseGridSize(for: metalViewportSize)
            lastLeasedCols = target.cols
            lastLeasedRows = target.rows
            store.toggleSizeLease(cols: target.cols, rows: target.rows)
        }
    }

    private func handleMetalViewportResize(_ size: CGSize) {
        metalViewportSize = size
        guard store.hasSizeLease, size.width > 40, size.height > 40 else { return }
        let target = preferredLeaseGridSize(for: size)
        guard target.cols != lastLeasedCols || target.rows != lastLeasedRows else { return }
        leaseResizeTask?.cancel()
        leaseResizeTask = Task { @MainActor in
            try? await Task.sleep(nanoseconds: 180_000_000)
            guard !Task.isCancelled, store.hasSizeLease else { return }
            let latest = preferredLeaseGridSize(for: metalViewportSize)
            guard latest.cols != lastLeasedCols || latest.rows != lastLeasedRows else { return }
            lastLeasedCols = latest.cols
            lastLeasedRows = latest.rows
            store.updateSizeLeaseIfActive(cols: latest.cols, rows: latest.rows)
        }
    }

    // MARK: - Floating Action Dock (Unified Portrait & Landscape)

    private var floatingActionDock: some View {
        HStack(spacing: 4) {
            if isImmersiveFullscreen && store.hasSizeLease {
                Text("LEASE")
                    .font(.system(size: 10, weight: .bold))
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(theme.warning.opacity(0.22), in: Capsule())
                    .foregroundStyle(theme.warning)
                    .padding(.leading, 4)
            }

            if store.renderLayer != .transcript {
                Button {
                    triggerKeyHaptic()
                    withAnimation(.easeInOut(duration: 0.16)) {
                        showKeyStrip.toggle()
                    }
                } label: {
                    Image(systemName: "command")
                        .font(.system(size: 16, weight: .semibold))
                        .foregroundStyle(showKeyStrip ? theme.accent : theme.foreground)
                        .frame(width: 44, height: 40)
                        .background(
                            showKeyStrip
                                ? theme.accent.opacity(theme.isDark ? 0.24 : 0.16)
                                : Color.clear,
                            in: Capsule()
                        )
                        .contentShape(Capsule())
                }
                .buttonStyle(FloatingDockButtonStyle(highlightColor: theme.foreground.opacity(0.12)))
                .accessibilityLabel(showKeyStrip ? "Hide Keys" : "Show Keys")
            }

            Button {
                triggerKeyHaptic()
                openComposerAndFocus()
            } label: {
                ZStack(alignment: .topTrailing) {
                    Image(systemName: "keyboard")
                        .font(.system(size: 16, weight: .semibold))
                        .foregroundStyle(theme.foreground)
                        .frame(width: 44, height: 40)

                    if hasPendingComposerContent {
                        Circle()
                            .fill(theme.accent)
                            .frame(width: 7, height: 7)
                            .offset(x: -7, y: 7)
                    }
                }
                .contentShape(Capsule())
            }
            .buttonStyle(FloatingDockButtonStyle(highlightColor: theme.foreground.opacity(0.12)))
            .accessibilityLabel("Compose Input")

            Button {
                triggerKeyHaptic()
                withAnimation(.easeInOut(duration: 0.18)) {
                    isImmersiveFullscreen.toggle()
                }
            } label: {
                Image(
                    systemName: isImmersiveFullscreen
                        ? "arrow.down.right.and.arrow.up.left"
                        : "arrow.up.left.and.arrow.down.right"
                )
                .font(.system(size: 15, weight: .semibold))
                .foregroundStyle(isImmersiveFullscreen ? theme.accent : theme.foreground)
                .frame(width: 44, height: 40)
                .contentShape(Capsule())
            }
            .buttonStyle(FloatingDockButtonStyle(highlightColor: theme.foreground.opacity(0.12)))
            .accessibilityLabel(isImmersiveFullscreen ? "Show Top Bar" : "Hide Top Bar")
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 4)
        .background(.ultraThinMaterial, in: Capsule())
        .background(
            theme.elevatedSurface.opacity(theme.isDark ? 0.72 : 0.78),
            in: Capsule()
        )
        .overlay(
            Capsule()
                .stroke(theme.border.opacity(0.70), lineWidth: 0.8)
        )
        .contentShape(Capsule())
        .shadow(color: theme.shadowColor, radius: 8, y: 3)
        .padding(.trailing, 14)
        .padding(.bottom, 8)
    }

    private func openComposerAndFocus() {
        isComposerExpanded = true
        Task { @MainActor in
            await Task.yield()
            composerFocused = true
        }
    }

    // MARK: - Quick Approval + @file Suggestions + Attachments + Composer

    private var quickApprovalBar: some View {
        HStack(spacing: 8) {
            Button("Allow Once") {
                store.sendQuickApproval(action: .approveOnce)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(isCompactHeight ? .mini : .small)

            Button("Always") {
                store.sendQuickApproval(action: .approveAlways)
            }
            .buttonStyle(.bordered)
            .controlSize(isCompactHeight ? .mini : .small)

            Button("Deny", role: .destructive) {
                store.sendQuickApproval(action: .deny)
            }
            .buttonStyle(.bordered)
            .controlSize(isCompactHeight ? .mini : .small)

            Spacer()

            Button("Stop") {
                store.sendQuickApproval(action: .interrupt)
            }
            .buttonStyle(.bordered)
            .controlSize(isCompactHeight ? .mini : .small)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, isCompactHeight ? 5 : 8)
        .background(theme.warning.opacity(theme.isDark ? 0.12 : 0.10))
        .overlay(alignment: .top) {
            Rectangle().fill(theme.warning.opacity(0.28)).frame(height: 0.5)
        }
    }

    private var mentionSuggestionStrip: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(mentionResults, id: \.path) { hit in
                    Button {
                        applyMention(hit)
                    } label: {
                        Label(hit.name, systemImage: hit.isDir ? "folder" : "doc.text")
                            .font(.caption)
                            .foregroundStyle(theme.accent)
                            .padding(.horizontal, 9)
                            .padding(.vertical, isCompactHeight ? 3.5 : 5)
                            .background(
                                theme.accent.opacity(theme.isDark ? 0.18 : 0.13),
                                in: Capsule()
                            )
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, isCompactHeight ? 4 : 6)
        }
        .background(theme.barBackground)
    }

    private var attachmentChipStrip: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(attachedHostPaths, id: \.self) { path in
                    HStack(spacing: 4) {
                        Image(systemName: "photo")
                            .font(.caption2)
                        Text((path as NSString).lastPathComponent)
                            .font(.caption2)
                        Button {
                            attachedHostPaths.removeAll { $0 == path }
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .font(.caption2)
                        }
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, isCompactHeight ? 3 : 4)
                    .background(theme.subtleSurface, in: Capsule())
                    .overlay(Capsule().stroke(theme.border.opacity(0.45), lineWidth: 1))
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, isCompactHeight ? 3 : 5)
        }
        .background(theme.barBackground)
    }

    private var composerBar: some View {
        HStack(alignment: .bottom, spacing: isCompactHeight ? 6 : 8) {
            PhotosPicker(selection: $selectedPhotoItem, matching: .images) {
                if isUploadingAttachment {
                    ProgressView()
                        .controlSize(.small)
                        .frame(width: isCompactHeight ? 24 : 28, height: isCompactHeight ? 24 : 28)
                } else {
                    Image(systemName: "plus.circle.fill")
                        .font(.system(size: isCompactHeight ? 21 : 24))
                        .foregroundStyle(theme.mutedForeground)
                }
            }
            .disabled(isUploadingAttachment)

            TextField("Message agent or command...", text: $promptDraft, axis: .vertical)
                .focused($composerFocused)
                .lineLimit(isCompactHeight ? 1...2 : 1...5)
                .padding(.horizontal, isCompactHeight ? 10 : 12)
                .padding(.vertical, isCompactHeight ? 5 : 8)
                .background(theme.subtleSurface, in: RoundedRectangle(cornerRadius: isCompactHeight ? 13 : 16))
                .overlay(
                    RoundedRectangle(cornerRadius: isCompactHeight ? 13 : 16)
                        .stroke(theme.border.opacity(0.5), lineWidth: 1)
                )
                .font(isCompactHeight ? .footnote : .subheadline)

            if isCompactHeight && store.renderLayer == .transcript && composerFocused {
                keyChip("/") { promptDraft.append("/") }
                keyChip("@") { promptDraft.append("@") }
            } else if store.renderLayer != .transcript {
                Button {
                    triggerKeyHaptic()
                    withAnimation(.easeInOut(duration: 0.16)) {
                        showKeyStrip.toggle()
                    }
                } label: {
                    Image(systemName: "command")
                        .font(.system(size: isCompactHeight ? 12.5 : 13.5, weight: .semibold))
                        .foregroundStyle(showKeyStrip ? theme.accent : theme.mutedForeground)
                        .frame(width: isCompactHeight ? 28 : 30, height: isCompactHeight ? 28 : 30)
                        .background(
                            showKeyStrip
                                ? theme.accent.opacity(theme.isDark ? 0.22 : 0.15)
                                : theme.subtleSurface,
                            in: RoundedRectangle(cornerRadius: 8)
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 8)
                                .stroke(
                                    showKeyStrip
                                        ? theme.accent.opacity(0.55)
                                        : theme.border.opacity(0.45),
                                    lineWidth: 1
                                )
                        )
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(showKeyStrip ? "Hide Keys" : "Show Keys")
            }

            let trimmedDraft = promptDraft.trimmingCharacters(in: .whitespacesAndNewlines)
            let hasDraftContent = !trimmedDraft.isEmpty || !attachedHostPaths.isEmpty
            let canSendBareReturn = !hasDraftContent && store.renderLayer != .transcript

            Button {
                if hasDraftContent {
                    if livePane.agentName != nil {
                        store.sendPrompt(trimmedDraft, attachments: attachedHostPaths)
                    } else {
                        let combined = ([trimmedDraft] + attachedHostPaths)
                            .filter { !$0.isEmpty }
                            .joined(separator: " ")
                        store.sendRawText(combined + "\r")
                    }
                    promptDraft = ""
                    attachedHostPaths = []
                    mentionResults = []
                } else if canSendBareReturn {
                    triggerKeyHaptic()
                    store.sendRawText("\r")
                }
            } label: {
                if canSendBareReturn {
                    Image(systemName: "return")
                        .font(.system(size: isCompactHeight ? 12 : 13, weight: .bold))
                        .foregroundStyle(theme.onAccent)
                        .frame(width: isCompactHeight ? 26 : 28, height: isCompactHeight ? 26 : 28)
                        .background(theme.accent, in: Circle())
                } else {
                    Image(systemName: "arrow.up.circle.fill")
                        .font(.system(size: isCompactHeight ? 26 : 28))
                }
            }
            .disabled(!hasDraftContent && !canSendBareReturn)
            .accessibilityLabel(canSendBareReturn ? "Send Enter" : "Send")

            if !showAgentAccessoryBar {
                Button {
                    if composerFocused {
                        dismissKeyboard()
                    } else {
                        withAnimation(.easeInOut(duration: 0.16)) {
                            isComposerExpanded = false
                        }
                    }
                } label: {
                    Image(systemName: composerFocused ? "keyboard.chevron.compact.down" : "chevron.down")
                        .font(.system(size: 14, weight: .medium))
                        .foregroundStyle(theme.mutedForeground)
                        .frame(width: 28, height: 28)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(composerFocused ? "Dismiss Keyboard" : "Collapse Input")
            }
        }
        .padding(.horizontal, isCompactHeight ? 10 : 12)
        .padding(.top, isCompactHeight ? 4 : 8)
        .padding(.bottom, isCompactHeight ? 4 : 6)
        .background(theme.barBackground)
        .overlay(alignment: .top) {
            Rectangle().fill(theme.divider).frame(height: 0.5)
        }
    }

    private var agentKeyboardAccessoryBar: some View {
        HStack(spacing: 8) {
            keyChip("/") { promptDraft.append("/") }
            keyChip("@") { promptDraft.append("@") }
            Spacer()
            Button {
                dismissKeyboard()
            } label: {
                Image(systemName: "keyboard.chevron.compact.down")
                    .font(.system(size: 16, weight: .medium))
                    .foregroundStyle(theme.mutedForeground)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 5)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Dismiss Keyboard")
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 5)
        .background(theme.accessoryBarBackground)
    }

    private var adaptiveKeyboardAccessoryBar: some View {
        HStack(spacing: 0) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: isCompactHeight ? 6 : 7) {
                    keyChip("↵", emphasized: true) { store.sendRawText("\r") }
                    keyChip("↑") { store.sendRawText("\u{1B}[A") }
                    keyChip("↓") { store.sendRawText("\u{1B}[B") }
                    keyChip("←") { store.sendRawText("\u{1B}[D") }
                    keyChip("→") { store.sendRawText("\u{1B}[C") }
                    keyChip("Esc") { store.sendRawText("\u{1B}") }
                    keyChip("Space") { store.sendRawText(" ") }
                    keyChip("Tab") { store.sendRawText("\t") }
                    keyChip("Ctrl+C") { store.sendRawText("\u{03}") }
                    keyChip("/") { promptDraft.append("/") }
                    keyChip("@") { promptDraft.append("@") }
                    keyChip("|") { store.sendRawText("|") }
                }
                .padding(.leading, 12)
                .padding(.trailing, 8)
                .padding(.vertical, isCompactHeight ? 4 : 6)
            }

            Divider()
                .frame(height: 16)
                .overlay(theme.divider)
            Button {
                withAnimation(.easeInOut(duration: 0.16)) {
                    showKeyStrip = false
                }
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(theme.mutedForeground)
                    .frame(width: 36, height: 30)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Hide Keys")
        }
        .background(theme.accessoryBarBackground)
        .overlay(alignment: .top) {
            if !showComposerBar {
                Rectangle().fill(theme.divider).frame(height: 0.5)
            }
        }
    }

    private func dismissKeyboard() {
        composerFocused = false
        if !hasPendingComposerContent {
            withAnimation(.easeInOut(duration: 0.16)) {
                isComposerExpanded = false
            }
        }
        UIApplication.shared.sendAction(
            #selector(UIResponder.resignFirstResponder),
            to: nil,
            from: nil,
            for: nil
        )
    }

    private func triggerKeyHaptic() {
        UIImpactFeedbackGenerator(style: .light).impactOccurred()
    }

    private func keyChip(
        _ label: String,
        emphasized: Bool = false,
        action: @escaping () -> Void
    ) -> some View {
        Button {
            triggerKeyHaptic()
            action()
        } label: {
            Text(label)
                .font(.system(.caption, design: .monospaced).weight(emphasized ? .bold : .medium))
                .padding(.horizontal, isCompactHeight ? 8 : 9)
                .padding(.vertical, isCompactHeight ? 3.5 : 5)
                .background(
                    emphasized
                        ? theme.accent.opacity(theme.isDark ? 0.24 : 0.16)
                        : theme.subtleSurface,
                    in: RoundedRectangle(cornerRadius: 7)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 7)
                        .stroke(
                            emphasized ? theme.accent.opacity(0.55) : theme.border.opacity(0.45),
                            lineWidth: 1
                        )
                )
                .foregroundStyle(emphasized ? theme.accent : theme.foreground)
        }
        .buttonStyle(.plain)
    }
}

private enum TranscriptDisplayBlock: Identifiable {
    case single(FfiTranscriptEntry)
    case activityGroup([FfiTranscriptEntry])

    var id: UInt64 {
        switch self {
        case .single(let entry):
            return entry.seq
        case .activityGroup(let entries):
            return entries.first?.seq ?? 0
        }
    }

    /// Groups consecutive intermediate entries (`thinking`, `toolCall`, `toolResult`)
    /// into a single collapsible activity bar so user messages, AI replies, and
    /// inline file diffs remain the unmistakable visual focus.
    static func group(_ entries: [FfiTranscriptEntry]) -> [TranscriptDisplayBlock] {
        var result: [TranscriptDisplayBlock] = []
        var buffer: [FfiTranscriptEntry] = []

        func flushBuffer() {
            if !buffer.isEmpty {
                result.append(.activityGroup(buffer))
                buffer.removeAll(keepingCapacity: true)
            }
        }

        for entry in entries {
            switch entry.kind {
            case .thinking, .toolCall, .toolResult:
                buffer.append(entry)
            case .userPrompt, .assistantMarkdown, .editDiff, .systemNotice:
                flushBuffer()
                result.append(.single(entry))
            }
        }
        flushBuffer()
        return result
    }
}

private struct TranscriptActivityGroupCard: View {
    let entries: [FfiTranscriptEntry]
    let isLiveWorking: Bool
    let theme: MobileTheme

    @State private var expanded: Bool = false

    private var toolCalls: [FfiTranscriptEntry] {
        entries.filter { $0.kind == .toolCall }
    }

    private var errorCount: Int {
        entries.filter { $0.isError }.count
    }

    private var summaryTitle: String {
        if isLiveWorking {
            if let latestTool = toolCalls.last, !latestTool.title.isEmpty {
                let countLabel = toolCalls.count > 1 ? " (\(toolCalls.count) steps)" : ""
                return "\(latestTool.title)\(countLabel)"
            }
            return "Thinking…"
        }
        if toolCalls.isEmpty {
            return entries.count == 1 ? "Thought process" : "Thought process (\(entries.count))"
        }
        let stepWord = toolCalls.count == 1 ? "1 step" : "\(toolCalls.count) steps"
        var uniqueTools: [String] = []
        for call in toolCalls {
            let raw = call.toolName ?? call.title
            let clean = friendlyToolLabel(raw)
            if !clean.isEmpty && !uniqueTools.contains(clean) {
                uniqueTools.append(clean)
            }
            if uniqueTools.count == 2 { break }
        }
        if uniqueTools.isEmpty {
            return stepWord
        }
        return "\(stepWord) · \(uniqueTools.joined(separator: ", "))"
    }

    private func friendlyToolLabel(_ raw: String) -> String {
        switch raw.lowercased() {
        case "run_command", "bash", "shell": "command"
        case "read_file", "read": "read"
        case "edit_file", "edit", "multiedit": "edit"
        case "write_file", "write": "write"
        case "update_steps": "plan"
        case "search_web": "search"
        case "invoke_subagent": "subagent"
        default: raw
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button {
                withAnimation(.easeInOut(duration: 0.18)) {
                    expanded.toggle()
                }
            } label: {
                HStack(spacing: 7) {
                    if isLiveWorking {
                        ProgressView()
                            .controlSize(.mini)
                    } else if errorCount > 0 {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .font(.caption2)
                            .foregroundStyle(theme.danger)
                    } else {
                        Image(systemName: toolCalls.isEmpty ? "brain" : "bolt.fill")
                            .font(.caption2)
                            .foregroundStyle(theme.mutedForeground)
                    }

                    Text(summaryTitle)
                        .font(.caption.weight(.medium))
                        .foregroundStyle(isLiveWorking ? theme.foreground : theme.mutedForeground)
                        .lineLimit(1)
                        .truncationMode(.tail)

                    if errorCount > 0 {
                        Text("\(errorCount) err")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(theme.danger)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1.5)
                            .background(theme.danger.opacity(theme.isDark ? 0.2 : 0.12), in: Capsule())
                    }

                    Spacer(minLength: 4)

                    Image(systemName: expanded ? "chevron.down" : "chevron.right")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(theme.mutedForeground.opacity(0.65))
                }
                .padding(.horizontal, 11)
                .padding(.vertical, 8)
                .background(
                    errorCount > 0
                        ? theme.danger.opacity(theme.isDark ? 0.10 : 0.06)
                        : theme.subtleSurface.opacity(theme.isDark ? 0.65 : 0.65),
                    in: RoundedRectangle(cornerRadius: 10, style: .continuous)
                )
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if expanded {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(entries, id: \.seq) { item in
                        TranscriptEntryCard(entry: item, theme: theme, onOpenDiff: {})
                    }
                }
                .padding(.leading, 8)
            }
        }
    }
}

private struct TranscriptEntryCard: View {
    let entry: FfiTranscriptEntry
    let theme: MobileTheme
    let onOpenDiff: () -> Void

    @State private var expanded: Bool = false

    var body: some View {
        switch entry.kind {
        case .userPrompt:
            HStack {
                Spacer(minLength: 32)
                Text(entry.body)
                    .font(.subheadline)
                    .foregroundStyle(theme.foreground)
                    .padding(12)
                    .background(
                        theme.accent.opacity(theme.isDark ? 0.22 : 0.15),
                        in: RoundedRectangle(cornerRadius: 14)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 14)
                            .stroke(theme.accent.opacity(0.32), lineWidth: 1)
                    )
            }

        case .assistantMarkdown:
            VStack(alignment: .leading, spacing: 8) {
                if !entry.title.isEmpty {
                    Text(entry.title)
                        .font(.caption2.weight(.medium))
                        .foregroundStyle(theme.mutedForeground)
                }
                MarkdownContentView(markdown: entry.body, theme: theme)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(13)
            .background(
                theme.isDark ? theme.cardBackground : theme.elevatedSurface,
                in: RoundedRectangle(cornerRadius: 14, style: .continuous)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .stroke(theme.border.opacity(0.42), lineWidth: 1)
            )

        case .thinking:
            DisclosureGroup(isExpanded: $expanded) {
                Text(entry.body)
                    .font(.caption)
                    .foregroundStyle(theme.mutedForeground)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.top, 4)
                    .textSelection(.enabled)
            } label: {
                Label("Thinking", systemImage: "brain")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(theme.mutedForeground)
            }
            .padding(10)
            .background(theme.nestedCardBackground, in: RoundedRectangle(cornerRadius: 10))
            .overlay(
                RoundedRectangle(cornerRadius: 10)
                    .stroke(theme.border.opacity(0.35), lineWidth: 1)
            )

        case .toolCall:
            DisclosureGroup(isExpanded: $expanded) {
                if !entry.body.isEmpty {
                    Text(entry.body)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(theme.mutedForeground)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.top, 4)
                        .textSelection(.enabled)
                }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: toolIconName(for: entry.toolName))
                        .font(.caption)
                        .foregroundStyle(theme.accent)
                    Text(entry.title.isEmpty ? (entry.toolName ?? "Tool") : entry.title)
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(theme.foreground)
                        .lineLimit(2)
                        .multilineTextAlignment(.leading)
                    Spacer(minLength: 4)
                    if let tool = entry.toolName, !tool.isEmpty, tool != entry.title {
                        Text(tool)
                            .font(.system(.caption2, design: .monospaced))
                            .foregroundStyle(theme.mutedForeground)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1.5)
                            .background(theme.subtleSurface, in: Capsule())
                            .fixedSize()
                    }
                }
            }
            .padding(10)
            .background(theme.cardBackground, in: RoundedRectangle(cornerRadius: 10))
            .overlay(
                RoundedRectangle(cornerRadius: 10)
                    .stroke(theme.border.opacity(0.4), lineWidth: 1)
            )

        case .toolResult:
            DisclosureGroup(isExpanded: $expanded) {
                Text(entry.body)
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(entry.isError ? theme.danger : theme.mutedForeground)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.top, 4)
                    .textSelection(.enabled)
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: entry.isError ? "xmark.octagon.fill" : "checkmark.circle.fill")
                        .font(.caption)
                        .foregroundStyle(entry.isError ? theme.danger : theme.success)
                    Text(entry.title.isEmpty ? (entry.toolName ?? "Result") : entry.title)
                        .font(.caption.weight(.medium))
                        .foregroundStyle(entry.isError ? theme.danger : theme.foreground)
                        .fixedSize()
                    if let firstLine = firstNonEmptyLine(entry.body) {
                        Text(firstLine)
                            .font(.system(.caption2, design: .monospaced))
                            .foregroundStyle(theme.mutedForeground)
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                }
            }
            .padding(10)
            .background(
                entry.isError
                    ? theme.danger.opacity(theme.isDark ? 0.12 : 0.08)
                    : theme.nestedCardBackground,
                in: RoundedRectangle(cornerRadius: 10)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 10)
                    .stroke(
                        entry.isError ? theme.danger.opacity(0.35) : theme.border.opacity(0.35),
                        lineWidth: 1
                    )
            )

        case .editDiff:
            Button(action: onOpenDiff) {
                let rawPath = entry.filePath ?? entry.title
                let basename = (rawPath as NSString).lastPathComponent
                HStack {
                    Image(systemName: "doc.text.magnifyingglass")
                        .foregroundStyle(theme.success)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(basename.isEmpty ? rawPath : basename)
                            .font(.system(.caption, design: .monospaced).weight(.semibold))
                            .foregroundStyle(theme.foreground)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        Text(rawPath == basename ? "Tap to inspect inline diff" : rawPath)
                            .font(.system(.caption2, design: .monospaced))
                            .foregroundStyle(theme.mutedForeground)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    Spacer()
                    Image(systemName: "chevron.right")
                        .font(.caption2)
                        .foregroundStyle(theme.mutedForeground.opacity(0.7))
                }
                .padding(11)
                .background(
                    theme.success.opacity(theme.isDark ? 0.10 : 0.08),
                    in: RoundedRectangle(cornerRadius: 10)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 10)
                        .stroke(theme.success.opacity(0.30), lineWidth: 1)
                )
            }
            .buttonStyle(.plain)

        case .systemNotice:
            Text(entry.body)
                .font(.caption)
                .foregroundStyle(theme.mutedForeground)
                .frame(maxWidth: .infinity, alignment: .center)
                .padding(.vertical, 4)
        }
    }

    private func toolIconName(for tool: String?) -> String {
        switch tool?.lowercased() {
        case "run_command", "bash", "shell":
            return "terminal"
        case "read_file", "read":
            return "doc.text"
        case "edit_file", "edit", "multiedit", "write_file", "write":
            return "pencil"
        case "update_steps":
            return "checklist"
        case "search_web":
            return "globe"
        case "invoke_subagent":
            return "person.2"
        default:
            return "wrench.and.screwdriver"
        }
    }

    private func firstNonEmptyLine(_ text: String) -> String? {
        text.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .first { !$0.isEmpty }
    }
}

private struct ScrollOverflowMetrics: Equatable {
    var contentHeight: CGFloat
    var containerHeight: CGFloat
    var isNearBottom: Bool

    var overflows: Bool {
        containerHeight > 0 && contentHeight > containerHeight + 2
    }
}

private extension View {
    /// Starts overflowing terminal/transcript lists directly at the bottom (newest
    /// records) on Frame 1 while keeping short content cleanly top-aligned, and
    /// preserving the user's scroll position when reading earlier history.
    @ViewBuilder
    func applyBottomDefaultScrollAnchor(followBottom: Bool) -> some View {
        if #available(iOS 18.0, *) {
            self
                .defaultScrollAnchor(.bottom, for: .initialOffset)
                .defaultScrollAnchor(.top, for: .alignment)
                .defaultScrollAnchor(followBottom ? .bottom : .top, for: .sizeChanges)
        } else {
            self
        }
    }

    @ViewBuilder
    func trackScrollOverflow(
        onMetricsChange: @escaping (ScrollOverflowMetrics) -> Void,
        onUserScrollingChange: @escaping (Bool) -> Void,
        onFallbackViewportHeightChange: @escaping (CGFloat) -> Void
    ) -> some View {
        if #available(iOS 18.0, *) {
            self
                .onScrollGeometryChange(for: ScrollOverflowMetrics.self) { geo in
                    let contentHeight = geo.contentSize.height.rounded()
                    let containerHeight = geo.containerSize.height.rounded()
                    let overflows = containerHeight > 0 && contentHeight > containerHeight + 2
                    let distanceFromBottom = max(0, geo.contentSize.height - geo.visibleRect.maxY)
                    return ScrollOverflowMetrics(
                        contentHeight: contentHeight,
                        containerHeight: containerHeight,
                        isNearBottom: !overflows || distanceFromBottom <= 36
                    )
                } action: { _, metrics in
                    onMetricsChange(metrics)
                }
                .onScrollPhaseChange { _, newPhase in
                    let userDriven = newPhase == .tracking
                        || newPhase == .interacting
                        || newPhase == .decelerating
                    onUserScrollingChange(userDriven)
                }
        } else {
            self.background(
                GeometryReader { viewportGeo in
                    Color.clear
                        .onAppear {
                            onFallbackViewportHeightChange(viewportGeo.size.height)
                        }
                        .onChange(of: viewportGeo.size.height) { _, newHeight in
                            onFallbackViewportHeightChange(newHeight)
                        }
                }
            )
        }
    }
}

private struct FloatingDockButtonStyle: ButtonStyle {
    let highlightColor: Color

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(
                configuration.isPressed ? highlightColor : Color.clear,
                in: Capsule()
            )
            .scaleEffect(configuration.isPressed ? 0.92 : 1.0)
            .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
    }
}

/// Re-enables the native left-edge interactive pop gesture in portrait mode even when
/// the navigation bar is hidden in fullscreen, and disables iOS 26+'s full-screen content
/// pop while in Metal terminal mode so single-finger terminal drags never collide.
private struct PortraitInteractivePopBridge: UIViewControllerRepresentable {
    let enableEdgePopWhenBarHidden: Bool
    let disableFullScreenContentPop: Bool
    let isNavigationBarHidden: Bool

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func makeUIViewController(context: Context) -> BridgeController {
        let vc = BridgeController()
        vc.onAttachOrLayout = { [weak coordinator = context.coordinator, weak vc] in
            guard let vc else { return }
            coordinator?.apply(from: vc)
        }
        return vc
    }

    func updateUIViewController(_ uiViewController: BridgeController, context: Context) {
        let coordinator = context.coordinator
        coordinator.enableEdgePopWhenBarHidden = enableEdgePopWhenBarHidden
        coordinator.disableFullScreenContentPop = disableFullScreenContentPop
        coordinator.apply(from: uiViewController)
        // Re-apply on the next runloop tick in case SwiftUI toggles
        // UINavigationController.setNavigationBarHidden after updateUIViewController.
        DispatchQueue.main.async { [weak coordinator, weak uiViewController] in
            guard let coordinator, let uiViewController else { return }
            coordinator.apply(from: uiViewController)
        }
    }

    static func dismantleUIViewController(_ uiViewController: BridgeController, coordinator: Coordinator) {
        coordinator.restore()
    }

    final class BridgeController: UIViewController {
        var onAttachOrLayout: (() -> Void)?

        override func viewDidLoad() {
            super.viewDidLoad()
            view.backgroundColor = .clear
            view.isUserInteractionEnabled = false
        }

        override func didMove(toParent parent: UIViewController?) {
            super.didMove(toParent: parent)
            if parent != nil {
                onAttachOrLayout?()
            }
        }

        override func viewDidAppear(_ animated: Bool) {
            super.viewDidAppear(animated)
            onAttachOrLayout?()
        }

        override func viewDidLayoutSubviews() {
            super.viewDidLayoutSubviews()
            onAttachOrLayout?()
        }
    }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        var enableEdgePopWhenBarHidden: Bool = true
        var disableFullScreenContentPop: Bool = false

        private weak var navigationController: UINavigationController?
        private weak var originalEdgePopDelegate: UIGestureRecognizerDelegate?
        private var hasSavedEdgeDelegate: Bool = false
        private var savedContentPopEnabled: Bool?

        deinit {
            if Thread.isMainThread {
                restore()
            }
        }

        func apply(from controller: UIViewController) {
            guard let nav = controller.navigationController else { return }
            if navigationController !== nav {
                restore()
                navigationController = nav
                hasSavedEdgeDelegate = false
                savedContentPopEnabled = nil
            }

            if let edgePop = nav.interactivePopGestureRecognizer {
                if enableEdgePopWhenBarHidden {
                    if !hasSavedEdgeDelegate {
                        if edgePop.delegate !== self {
                            originalEdgePopDelegate = edgePop.delegate
                        }
                        hasSavedEdgeDelegate = true
                    }
                    edgePop.isEnabled = true
                    if edgePop.delegate !== self {
                        edgePop.delegate = self
                    }
                } else if hasSavedEdgeDelegate {
                    if edgePop.delegate === self {
                        edgePop.delegate = originalEdgePopDelegate
                    }
                    hasSavedEdgeDelegate = false
                }
            }

            if #available(iOS 26.0, *) {
                if let contentPop = nav.interactiveContentPopGestureRecognizer {
                    if disableFullScreenContentPop {
                        if savedContentPopEnabled == nil {
                            savedContentPopEnabled = contentPop.isEnabled
                        }
                        if contentPop.isEnabled {
                            contentPop.isEnabled = false
                        }
                    } else if let prior = savedContentPopEnabled {
                        contentPop.isEnabled = prior
                        savedContentPopEnabled = nil
                    }
                }
            }
        }

        func restore() {
            guard let nav = navigationController else { return }
            if hasSavedEdgeDelegate, let edgePop = nav.interactivePopGestureRecognizer {
                if edgePop.delegate === self {
                    edgePop.delegate = originalEdgePopDelegate
                }
            }
            if #available(iOS 26.0, *) {
                if let prior = savedContentPopEnabled,
                   let contentPop = nav.interactiveContentPopGestureRecognizer {
                    contentPop.isEnabled = prior
                }
            }
            hasSavedEdgeDelegate = false
            savedContentPopEnabled = nil
            navigationController = nil
        }

        func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
            guard let nav = navigationController,
                  nav.viewControllers.count > 1,
                  nav.transitionCoordinator == nil else {
                return false
            }
            return enableEdgePopWhenBarHidden
        }

        func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldBeRequiredToFailBy otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            otherGestureRecognizer.view is UIScrollView
        }
    }
}
