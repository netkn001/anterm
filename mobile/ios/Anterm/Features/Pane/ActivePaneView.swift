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
    @FocusState private var composerFocused: Bool
    @State private var promptDraft: String = ""
    @State private var attachedHostPaths: [String] = []
    @State private var selectedPhotoItem: PhotosPickerItem?
    @State private var isUploadingAttachment: Bool = false

    @State private var mentionResults: [FfiFileEntry] = []
    @State private var showTranscriptDiffSheet: Bool = false
    @State private var selectedDiffEntry: FfiTranscriptEntry?
    @State private var showRepoDiffSheet: Bool = false
    @State private var showFileBrowserSheet: Bool = false
    @State private var reflowFollowBottom: Bool = true

    private var livePane: MobilePaneItem {
        store.activePane ?? pane
    }

    private var theme: MobileTheme {
        store.theme
    }

    var body: some View {
        VStack(spacing: 0) {
            layerSwitcherBar

            if store.isReconnecting || !store.isConnected {
                HStack(spacing: 8) {
                    if store.isReconnecting {
                        ProgressView()
                            .controlSize(.mini)
                        Text(store.connectionStatus)
                            .font(.caption)
                            .foregroundStyle(theme.warning)
                    } else {
                        Image(systemName: "wifi.exclamationmark")
                            .font(.caption)
                            .foregroundStyle(theme.warning)
                        Text(store.connectionStatus)
                            .font(.caption)
                            .foregroundStyle(theme.warning)
                        Spacer()
                        Button("Reconnect") {
                            Task { await store.reconnectActiveHost(reason: "Reconnecting...") }
                        }
                        .font(.caption.weight(.semibold))
                        .buttonStyle(.borderedProminent)
                        .controlSize(.mini)
                    }
                    if store.isReconnecting {
                        Spacer()
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(theme.warning.opacity(theme.isDark ? 0.14 : 0.10))
            }

            ZStack {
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

            if livePane.agentStatus == .waiting {
                quickApprovalBar
            }

            if !mentionResults.isEmpty {
                mentionSuggestionStrip
            }

            if !attachedHostPaths.isEmpty {
                attachmentChipStrip
            }

            composerBar
            adaptiveKeyboardAccessoryBar
        }
        .foregroundStyle(theme.foreground)
        .background(theme.canvasBackground.ignoresSafeArea())
        .toolbarColorScheme(theme.colorScheme, for: .navigationBar)
        .navigationTitle(livePane.title)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                if livePane.cwd != nil {
                    Button {
                        showRepoDiffSheet = true
                    } label: {
                        Image(systemName: "plus.forwardslash.minus")
                    }
                    .accessibilityLabel("Git Diff")

                    Button {
                        showFileBrowserSheet = true
                    } label: {
                        Image(systemName: "folder")
                    }
                    .accessibilityLabel("Files")
                }

                if let firstPort = livePane.listeningPorts.first {
                    Button {
                        Task { await store.openWebPreview(port: firstPort) }
                    } label: {
                        Image(systemName: "safari")
                    }
                    .accessibilityLabel("Preview Port \(String(firstPort))")
                }

                if store.renderLayer == .metal {
                    Button {
                        store.toggleSizeLease()
                    } label: {
                        Image(
                            systemName: store.hasSizeLease
                                ? "arrow.up.left.and.arrow.down.right"
                                : "rectangle.compress.vertical"
                        )
                    }
                    .tint(store.hasSizeLease ? theme.warning : theme.accent)
                    .accessibilityLabel(store.hasSizeLease ? "Release Width" : "Fit Phone")
                }
            }
        }
        .task(id: pane.id) {
            await store.openPane(pane)
        }
        .onDisappear {
            store.closeActivePane()
        }
        .onChange(of: promptDraft) { _, newValue in
            updateMentionSuggestions(for: newValue)
        }
        .onChange(of: selectedPhotoItem) { _, newItem in
            guard let newItem else { return }
            Task { await handlePhotoSelection(newItem) }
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
    }

    private func updateMentionSuggestions(for draft: String) {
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
        Task {
            let hits = await store.searchFiles(rootDir: cwd, query: query, limit: 8)
            mentionResults = hits
        }
    }

    private func applyMention(_ entry: FfiFileEntry) {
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

    private var layerSwitcherBar: some View {
        HStack(spacing: 8) {
            Picker("Mode", selection: $store.renderLayer) {
                ForEach(PaneRenderLayer.allCases) { layer in
                    Text(layer.rawValue).tag(layer)
                }
            }
            .pickerStyle(.segmented)

            if store.hasSizeLease {
                Text("LEASE")
                    .font(.caption2.weight(.bold))
                    .padding(.horizontal, 6)
                    .padding(.vertical, 3)
                    .background(theme.warning.opacity(0.22), in: Capsule())
                    .foregroundStyle(theme.warning)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(theme.barBackground)
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(theme.divider)
                .frame(height: 0.5)
        }
    }

    // MARK: - Layer 1: Native Agent Transcript Stream (0% PC PTY impact)

    private var transcriptStreamView: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 12) {
                    if store.transcriptEntries.isEmpty {
                        VStack(spacing: 8) {
                            Image(systemName: "sparkles")
                                .font(.title2)
                                .foregroundStyle(theme.mutedForeground)
                            Text("Waiting for agent transcript...")
                                .font(.subheadline)
                                .foregroundStyle(theme.mutedForeground)
                            Text("Zero interference with desktop PTY layout.")
                                .font(.caption)
                                .foregroundStyle(theme.mutedForeground.opacity(0.75))
                        }
                        .frame(maxWidth: .infinity)
                        .padding(.top, 48)
                    } else {
                        ForEach(store.transcriptEntries, id: \.seq) { entry in
                            TranscriptEntryCard(entry: entry, theme: theme) {
                                selectedDiffEntry = entry
                                showTranscriptDiffSheet = true
                            }
                            .id(entry.seq)
                        }
                    }
                }
                .padding(14)
            }
            .defaultScrollAnchor(.bottom)
            .scrollDismissesKeyboard(.interactively)
            .onTapGesture {
                if composerFocused { dismissKeyboard() }
            }
            .onChange(of: store.renderLayer) { _, nextLayer in
                if nextLayer == .transcript {
                    Task { await store.ensureTranscriptAttached(for: livePane) }
                }
            }
            .onChange(of: store.transcriptEntries.last?.seq) { _, lastSeq in
                if let lastSeq {
                    withAnimation(.easeOut(duration: 0.15)) {
                        proxy.scrollTo(lastSeq, anchor: .bottom)
                    }
                }
            }
        }
    }

    // MARK: - Layer 2: Zero-PC-Impact Reflow Terminal

    private var reflowTerminalView: some View {
        ScrollViewReader { proxy in
            ZStack(alignment: .bottomTrailing) {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 3) {
                        ForEach(store.reflowLines, id: \.rowIndex) { line in
                            if isHorizontalDividerLine(line.text) {
                                Divider()
                                    .overlay(reflowDividerColor(for: line))
                                    .padding(.vertical, 4)
                            } else {
                                Text(reflowAttributedLine(line))
                                    .font(.system(size: 13, weight: .regular, design: .monospaced))
                                    .lineSpacing(2)
                                    .multilineTextAlignment(.leading)
                                    .fixedSize(horizontal: false, vertical: true)
                                    .textSelection(.enabled)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                            }
                        }

                        Color.clear
                            .frame(height: 1)
                            .id("reflow-bottom")
                            .onAppear {
                                reflowFollowBottom = true
                            }
                            .onDisappear {
                                reflowFollowBottom = false
                            }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                }
                .defaultScrollAnchor(.bottom)
                .scrollDismissesKeyboard(.interactively)
                .onTapGesture {
                    if composerFocused { dismissKeyboard() }
                }
                .onAppear {
                    reflowFollowBottom = true
                    scrollReflowToBottom(proxy, animated: false)
                }
                .onChange(of: store.renderLayer) { _, layer in
                    if layer == .reflow {
                        reflowFollowBottom = true
                        scrollReflowToBottom(proxy, animated: false)
                    }
                }
                .onChange(of: store.reflowRevision) { _, _ in
                    if reflowFollowBottom {
                        scrollReflowToBottom(proxy, animated: false)
                    }
                }
                .onChange(of: store.reflowLines.count) { _, _ in
                    if reflowFollowBottom {
                        scrollReflowToBottom(proxy, animated: false)
                    }
                }

                if !reflowFollowBottom && !store.reflowLines.isEmpty {
                    Button {
                        reflowFollowBottom = true
                        scrollReflowToBottom(proxy, animated: true)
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
                    .padding(.bottom, 12)
                }
            }
        }
    }

    private func scrollReflowToBottom(_ proxy: ScrollViewProxy, animated: Bool) {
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
        Task { @MainActor in
            try? await Task.sleep(nanoseconds: 35_000_000)
            guard reflowFollowBottom else { return }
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
        VStack(spacing: 0) {
            if !store.hasSizeLease {
                HStack(spacing: 6) {
                    Image(systemName: "eye")
                        .font(.caption2)
                    Text("Peek mode (pinch to zoom, desktop width untouched).")
                        .font(.caption2)
                    Spacer()
                }
                .foregroundStyle(theme.mutedForeground)
                .padding(.horizontal, 12)
                .padding(.vertical, 5)
                .background(theme.barBackground)
            }
            MetalTerminalView(
                frameBytes: store.metalFrameBytes,
                theme: theme,
                onScroll: { delta in
                    store.scrollActivePane(delta: delta)
                }
            )
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .onTapGesture {
                if composerFocused { dismissKeyboard() }
            }
        }
    }

    // MARK: - Quick Approval + @file Suggestions + Attachments + Composer

    private var quickApprovalBar: some View {
        HStack(spacing: 8) {
            Button("Allow Once") {
                store.sendQuickApproval(action: .approveOnce)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)

            Button("Always") {
                store.sendQuickApproval(action: .approveAlways)
            }
            .buttonStyle(.bordered)
            .controlSize(.small)

            Button("Deny", role: .destructive) {
                store.sendQuickApproval(action: .deny)
            }
            .buttonStyle(.bordered)
            .controlSize(.small)

            Spacer()

            Button("Stop") {
                store.sendQuickApproval(action: .interrupt)
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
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
                            .padding(.vertical, 5)
                            .background(
                                theme.accent.opacity(theme.isDark ? 0.18 : 0.13),
                                in: Capsule()
                            )
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 6)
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
                    .padding(.vertical, 4)
                    .background(theme.subtleSurface, in: Capsule())
                    .overlay(Capsule().stroke(theme.border.opacity(0.45), lineWidth: 1))
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 5)
        }
        .background(theme.barBackground)
    }

    private var composerBar: some View {
        HStack(alignment: .bottom, spacing: 8) {
            PhotosPicker(selection: $selectedPhotoItem, matching: .images) {
                if isUploadingAttachment {
                    ProgressView()
                        .controlSize(.small)
                        .frame(width: 28, height: 28)
                } else {
                    Image(systemName: "plus.circle.fill")
                        .font(.system(size: 24))
                        .foregroundStyle(theme.mutedForeground)
                }
            }
            .disabled(isUploadingAttachment)

            TextField("Message agent or command...", text: $promptDraft, axis: .vertical)
                .focused($composerFocused)
                .lineLimit(1...5)
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .background(theme.subtleSurface, in: RoundedRectangle(cornerRadius: 16))
                .overlay(
                    RoundedRectangle(cornerRadius: 16)
                        .stroke(theme.border.opacity(0.5), lineWidth: 1)
                )
                .font(.subheadline)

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
                        .font(.system(size: 13, weight: .bold))
                        .foregroundStyle(theme.onAccent)
                        .frame(width: 28, height: 28)
                        .background(theme.accent, in: Circle())
                } else {
                    Image(systemName: "arrow.up.circle.fill")
                        .font(.system(size: 28))
                }
            }
            .disabled(!hasDraftContent && !canSendBareReturn)
            .accessibilityLabel(canSendBareReturn ? "Send Enter" : "Send")
        }
        .padding(.horizontal, 12)
        .padding(.top, 8)
        .padding(.bottom, 6)
        .background(theme.barBackground)
        .overlay(alignment: .top) {
            Rectangle().fill(theme.divider).frame(height: 0.5)
        }
    }

    private var adaptiveKeyboardAccessoryBar: some View {
        HStack(spacing: 0) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 7) {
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
                .padding(.vertical, 6)
            }

            if composerFocused {
                Divider()
                    .frame(height: 18)
                    .overlay(theme.divider)
                Button {
                    dismissKeyboard()
                } label: {
                    Image(systemName: "keyboard.chevron.compact.down")
                        .font(.system(size: 16, weight: .medium))
                        .foregroundStyle(theme.mutedForeground)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 6)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Dismiss Keyboard")
            }
        }
        .background(theme.accessoryBarBackground)
    }

    private func dismissKeyboard() {
        composerFocused = false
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
                .padding(.horizontal, 9)
                .padding(.vertical, 5)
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
            .padding(12)
            .background(theme.cardBackground, in: RoundedRectangle(cornerRadius: 12))
            .overlay(
                RoundedRectangle(cornerRadius: 12)
                    .stroke(theme.border.opacity(0.45), lineWidth: 1)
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
