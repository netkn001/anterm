import Foundation
import SwiftUI
import UIKit

/// Visual rendering layer chosen for the active mobile pane.
/// Layers 1 and 2 have 0% impact on the desktop PTY dimensions or layout.
enum PaneRenderLayer: String, CaseIterable, Identifiable {
    case transcript = "Agent"
    case reflow = "Reflow"
    case metal = "Terminal"

    var id: String { rawValue }
}

/// Mobile-side tab card model combining desktop tab structure with live Agent metadata.
struct MobileTabItem: Identifiable, Hashable {
    let id: String
    let title: String
    let tag: String?
    let desktopFocused: Bool
    let hibernated: Bool
    var panes: [MobilePaneItem]
}

struct MobilePaneItem: Identifiable, Hashable {
    let id: UInt64
    var title: String
    var cwd: String?
    var agentName: String?
    var agentStatus: FfiAgentStatus
    var agentDetail: String?
    var hasTranscript: Bool
    var listeningPorts: [UInt16]
}

/// Pair of an active AI coding-agent pane and its owning desktop tab, surfaced
/// at the top of the mobile workbench as the primary focal point.
struct MobileAgentSession: Identifiable, Hashable {
    var id: UInt64 { pane.id }
    let tab: MobileTabItem
    let pane: MobilePaneItem
}

/// One sidebar-style section of workspaces grouped by primary tag (or `nil`
/// for untagged tabs, always placed last to match the desktop sidebar).
struct MobileWorkspaceSection: Identifiable {
    var id: String { tag ?? "__untagged__" }
    let tag: String?
    let tabs: [MobileTabItem]
}

enum MobileDisplayFormat {
    static func agentDisplayName(_ raw: String) -> String {
        switch raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "antigravity", "agy": "Antigravity"
        case "claude", "claude-code": "Claude"
        case "codex": "Codex"
        case "gemini": "Gemini"
        case "opencode": "OpenCode"
        case "copilot": "Copilot"
        case "cursor": "Cursor"
        case "codebuddy": "CodeBuddy"
        case "traecode", "traecli": "Trae"
        case "ohmypi", "omp": "Oh My Pi"
        case "qodercli": "Qoder"
        case "qoderclicn": "Qoder CN"
        default: raw.capitalized
        }
    }

    static func abbreviateHome(_ path: String) -> String {
        let trimmed = path.trimmingCharacters(in: .whitespacesAndNewlines)
        for prefix in ["/Users/", "/home/"] {
            if trimmed.hasPrefix(prefix) {
                let rest = trimmed.dropFirst(prefix.count)
                if let slashIdx = rest.firstIndex(of: "/") {
                    let username = rest[..<slashIdx]
                    if !username.isEmpty && username != "Shared" {
                        let tail = rest[slashIdx...]
                        return tail == "/" ? "~" : "~\(tail)"
                    }
                } else if !rest.isEmpty && rest != "Shared" {
                    return "~"
                }
            }
        }
        return trimmed
    }

    static func shortLeaf(_ raw: String) -> String {
        let abbreviated = abbreviateHome(raw)
        if abbreviated == "~" || abbreviated == "/" {
            return abbreviated
        }
        let cleaned = abbreviated.trimmingCharacters(in: CharacterSet(charactersIn: "/\\"))
        if let last = cleaned.split(whereSeparator: { $0 == "/" || $0 == "\\" }).last,
           !last.isEmpty {
            return String(last)
        }
        return abbreviated
    }

    static func normalizedComparablePath(_ raw: String) -> String {
        var path = abbreviateHome(raw)
        while path.count > 1 && path.hasSuffix("/") {
            path.removeLast()
        }
        return path
    }

    /// Returns the most relevant user-facing web/dev port for badges, ignoring
    /// IANA ephemeral/IPC ports (>= 49152) such as internal agent sockets.
    static func previewablePort(from ports: [UInt16]) -> UInt16? {
        let candidates = ports.filter { $0 > 0 && $0 < 49152 }
        guard !candidates.isEmpty else { return nil }
        let preferred: [UInt16] = [3000, 5173, 5174, 8080, 8000, 4000, 4200, 8888, 9000]
        if let match = preferred.first(where: { candidates.contains($0) }) {
            return match
        }
        return candidates.first
    }
}

@MainActor
final class MobileWorkbenchStore: ObservableObject {
    @Published var pairedHosts: [FfiPairedHost] = []
    @Published var activeHost: FfiPairedHost?
    @Published var deviceName: String = UIDevice.current.name
    @Published var isConnected: Bool = false
    @Published var isConnecting: Bool = false
    @Published var isReconnecting: Bool = false
    @Published var connectionStatus: String = "Disconnected"
    @Published var errorBanner: String?

    @Published var tabs: [MobileTabItem] = []
    @Published var routes: [FfiRemoteRoute] = []
    @Published var desktopActiveTabId: String?
    @Published var selectedTag: String? = nil
    @Published var isRefreshingWorkspace: Bool = false

    @Published var activePane: MobilePaneItem?
    @Published var renderLayer: PaneRenderLayer = .reflow
    @Published var transcriptEntries: [FfiTranscriptEntry] = []
    @Published var reflowLines: [FfiReflowLine] = []
    @Published var reflowRevision: UInt64 = 0
    @Published var metalFrameBytes: Data = Data()
    @Published var hasSizeLease: Bool = false

    @Published var activePreviewURL: URL?
    @Published var showPairingSheet: Bool = false
    @Published var theme: MobileTheme = .fallbackDark

    private var client: MobileClient?
    private var hostSession: MobileHostSession?
    private var paneSession: MobilePaneSession?
    private var transcriptSession: MobileTranscriptSession?
    private var previewProxy: MobilePreviewProxy?
    private var pollTask: Task<Void, Never>?
    private var workspaceEventTask: Task<Void, Never>?
    private var reconnectTask: Task<Void, Never>?
    private var backgroundedAt: Date?
    private var lastPaneConsumedOffset: [UInt64: UInt64] = [:]

    init() {
        bootstrapClient()
    }

    private func bootstrapClient() {
        let dir = FileManager.default
            .urls(for: .applicationSupportDirectory, in: .userDomainMask)
            .first?
            .appendingPathComponent("anterm-mobile", isDirectory: true)
            ?? FileManager.default.temporaryDirectory.appendingPathComponent("anterm-mobile")

        do {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            let created = try MobileClient(
                storageDir: dir.path,
                deviceName: UIDevice.current.name
            )
            self.client = created
            self.deviceName = created.deviceName()
            self.pairedHosts = created.listPairedHosts()
            if let cachedTheme = created.lastSyncedTheme() {
                self.theme = MobileTheme(ffi: cachedTheme)
            }
        } catch {
            self.errorBanner = "Failed to initialize mobile core: \(error.localizedDescription)"
        }
    }

    var deviceNodeId: String {
        client?.deviceNodeId() ?? "unavailable"
    }

    var waitingPanes: [MobilePaneItem] {
        tabs.flatMap(\.panes).filter { $0.agentStatus == .waiting }
    }

    /// All live AI coding-agent panes sorted by urgency:
    /// waiting approval -> actively working -> desktop focused -> ready/idle.
    var agentSessions: [MobileAgentSession] {
        let pairs: [MobileAgentSession] = tabs.flatMap { tab in
            tab.panes
                .filter { $0.agentName != nil }
                .map { MobileAgentSession(tab: tab, pane: $0) }
        }
        return pairs.sorted { lhs, rhs in
            let lRank = agentPriorityRank(lhs)
            let rRank = agentPriorityRank(rhs)
            if lRank != rRank { return lRank < rRank }
            return lhs.pane.id < rhs.pane.id
        }
    }

    private func agentPriorityRank(_ session: MobileAgentSession) -> Int {
        switch session.pane.agentStatus {
        case .waiting: return 0
        case .error: return 1
        case .working: return session.tab.desktopFocused ? 2 : 3
        case .idle: return session.tab.desktopFocused ? 4 : 5
        }
    }

    /// Tags in desktop catalog order (preserving the order delivered by the snapshot).
    var availableTags: [String] {
        var seen = Set<String>()
        var ordered: [String] = []
        for tab in tabs {
            if let tag = tab.tag, seen.insert(tag).inserted {
                ordered.append(tag)
            }
        }
        return ordered
    }

    var filteredTabs: [MobileTabItem] {
        if let selectedTag {
            return tabs.filter { $0.tag == selectedTag }
        }
        // Keep tagged tabs first in PC catalog order and always put untagged tabs last.
        let tagged = tabs.filter { $0.tag != nil }
        let untagged = tabs.filter { $0.tag == nil }
        return tagged + untagged
    }

    /// Tabs grouped into PC-matching tag sections with untagged tabs trailing at the end.
    var workspaceSections: [MobileWorkspaceSection] {
        if let selectedTag {
            let matched = tabs.filter { $0.tag == selectedTag }
            return matched.isEmpty ? [] : [MobileWorkspaceSection(tag: selectedTag, tabs: matched)]
        }

        var sections: [MobileWorkspaceSection] = []
        for tag in availableTags {
            let group = tabs.filter { $0.tag == tag }
            if !group.isEmpty {
                sections.append(MobileWorkspaceSection(tag: tag, tabs: group))
            }
        }
        let untagged = tabs.filter { $0.tag == nil }
        if !untagged.isEmpty {
            sections.append(MobileWorkspaceSection(tag: nil, tabs: untagged))
        }
        return sections
    }

    var desktopFocusedTab: MobileTabItem? {
        if let activeId = desktopActiveTabId,
           let tab = tabs.first(where: { $0.id == activeId }) {
            return tab
        }
        return tabs.first(where: { $0.desktopFocused })
    }

    func tab(forPaneId paneId: UInt64) -> MobileTabItem? {
        tabs.first(where: { tab in tab.panes.contains(where: { $0.id == paneId }) })
    }

    /// Best default pane when tapping a workspace tab directly: prefers waiting,
    /// working, or any coding agent pane over plain background shells.
    func primaryPane(for tab: MobileTabItem) -> MobilePaneItem? {
        tab.panes.first(where: { $0.agentStatus == .waiting })
            ?? tab.panes.first(where: { $0.agentStatus == .working })
            ?? tab.panes.first(where: { $0.agentName != nil })
            ?? tab.panes.first
    }

    /// Returns the desktop's currently focused primary pane (prefers agent over empty shell).
    var desktopFocusedPane: MobilePaneItem? {
        guard let tab = desktopFocusedTab else { return nil }
        return primaryPane(for: tab)
    }

    func parsePairingPreview(_ uri: String) -> FfiPairingInfo? {
        try? parsePairingUri(uri: uri)
    }

    func pair(uri: String) async {
        guard let client else { return }
        errorBanner = nil
        connectionStatus = "Pairing..."
        do {
            let host = try await Task.detached(priority: .userInitiated) {
                try client.pairWithUri(uri: uri)
            }.value
            pairedHosts = client.listPairedHosts()
            showPairingSheet = false
            await connect(host: host)
        } catch {
            connectionStatus = "Disconnected"
            errorBanner = error.localizedDescription
        }
    }

    func connect(host: FfiPairedHost) async {
        guard let client, !isConnecting else { return }
        disconnect()
        isConnecting = true
        defer { isConnecting = false }
        errorBanner = nil
        connectionStatus = "Connecting to \(host.hostName)..."
        if let cached = client.cachedThemeForHost(hostNodeId: host.hostNodeId) {
            applyTheme(MobileTheme(ffi: cached))
        }
        do {
            let session = try await Task.detached(priority: .userInitiated) {
                try client.connectHost(hostNodeId: host.hostNodeId)
            }.value
            self.hostSession = session
            self.activeHost = host
            self.isConnected = true
            self.isReconnecting = false
            self.connectionStatus = "Connected · E2EE QUIC"
            syncThemeFromSession()
            await refreshWorkspace()
            startWorkspaceEventLoop()
        } catch {
            self.isConnected = false
            self.connectionStatus = "Disconnected"
            self.errorBanner = error.localizedDescription
        }
    }

    /// Called when iOS moves the app into background: pause polling tasks cleanly
    /// while preserving UI state so returning to foreground can resume seamlessly.
    func handleEnterBackground() {
        guard activeHost != nil else { return }
        backgroundedAt = Date()
        if let pane = paneSession {
            lastPaneConsumedOffset[pane.paneId()] = pane.consumedOffset()
        }
        pollTask?.cancel()
        pollTask = nil
        workspaceEventTask?.cancel()
        workspaceEventTask = nil
    }

    /// Called whenever iOS returns the app to `.active` (app switch, unlock, or
    /// dismissing a system overlay). Brief `.inactive -> .active` transitions
    /// (Control Center, Notification Center, PhotosPicker) never enter `.background`,
    /// so we leave healthy live connections untouched. For real background resumes,
    /// probe quickly up to 45s away before tearing down and reconnecting.
    func handleReturnToForeground() async {
        guard let host = activeHost, !isConnecting else { return }

        guard let bgAt = backgroundedAt else {
            // Brief `.inactive -> .active` transition without entering `.background`.
            // Only intervene if the session is actually disconnected (e.g. user pulled
            // down Control Center to toggle Wi-Fi back on).
            if hostSession == nil || !isConnected {
                if let existing = reconnectTask {
                    await existing.value
                } else {
                    await reconnectActiveHost(reason: "Reconnecting to \(host.hostName)...")
                }
            }
            return
        }

        let awaySeconds = Date().timeIntervalSince(bgAt)
        backgroundedAt = nil

        if let existing = reconnectTask {
            await existing.value
            return
        }

        if awaySeconds >= 45 || hostSession == nil {
            await reconnectActiveHost(reason: "Resuming \(host.hostName)...")
            return
        }

        guard let session = hostSession else {
            await reconnectActiveHost(reason: "Resuming \(host.hostName)...")
            return
        }

        let alive = await Task.detached(priority: .userInitiated) {
            session.probeAlive(timeoutMs: 1500)
        }.value

        guard activeHost?.hostNodeId == host.hostNodeId,
              self.hostSession === session else { return }

        if !alive {
            await reconnectActiveHost(reason: "Reconnecting to \(host.hostName)...")
            return
        }

        isConnected = true
        isReconnecting = false
        connectionStatus = "Connected · E2EE QUIC"
        syncThemeFromSession()
        startWorkspaceEventLoop()
        await refreshWorkspace()
        if let pane = activePane {
            if paneSession?.isAlive() != true {
                await openPane(pane, preserveLayer: true)
            } else {
                startPollingLoop()
            }
        }
    }

    /// Tear down dead/suspended QUIC sockets and transparently re-establish the
    /// E2EE session + active pane stream without clearing user navigation state.
    func reconnectActiveHost(reason: String = "Reconnecting...") async {
        if let existing = reconnectTask {
            await existing.value
            return
        }
        guard let client, let host = activeHost else { return }

        let task = Task { @MainActor [weak self] in
            guard let self else { return }
            defer { self.reconnectTask = nil }

            let paneToRestore = self.activePane
            if let existingPane = self.paneSession {
                self.lastPaneConsumedOffset[existingPane.paneId()] = existingPane.consumedOffset()
            }

            // Tear down stale transport while preserving activeHost/tabs/activePane UI.
            self.workspaceEventTask?.cancel()
            self.workspaceEventTask = nil
            self.pollTask?.cancel()
            self.pollTask = nil
            self.transcriptSession?.close()
            self.transcriptSession = nil
            self.paneSession?.close()
            self.paneSession = nil
            self.stopPreview()
            self.hostSession?.disconnect()
            self.hostSession = nil

            self.isConnected = false
            self.isReconnecting = true
            self.connectionStatus = reason

            let retryDelaysNs: [UInt64] = [0, 800_000_000, 1_800_000_000]
            var lastError: String = "Connection timed out"

            for (attempt, delay) in retryDelaysNs.enumerated() {
                guard !Task.isCancelled, self.activeHost?.hostNodeId == host.hostNodeId else {
                    self.isReconnecting = false
                    return
                }
                if delay > 0 {
                    self.connectionStatus = "Reconnecting (\(attempt + 1)/\(retryDelaysNs.count))..."
                    try? await Task.sleep(nanoseconds: delay)
                }
                guard !Task.isCancelled, self.activeHost?.hostNodeId == host.hostNodeId else {
                    self.isReconnecting = false
                    return
                }
                do {
                    let session = try await Task.detached(priority: .userInitiated) {
                        try client.connectHost(hostNodeId: host.hostNodeId)
                    }.value
                    guard !Task.isCancelled, self.activeHost?.hostNodeId == host.hostNodeId else {
                        session.disconnect()
                        self.isReconnecting = false
                        return
                    }
                    self.hostSession = session
                    self.isConnected = true
                    self.isReconnecting = false
                    self.errorBanner = nil
                    self.connectionStatus = "Connected · E2EE QUIC"
                    self.syncThemeFromSession()
                    await self.refreshWorkspace()
                    self.startWorkspaceEventLoop()
                    if let pane = paneToRestore, self.activePane?.id == pane.id {
                        await self.openPane(pane, preserveLayer: true)
                    }
                    return
                } catch {
                    lastError = error.localizedDescription
                }
            }

            self.isConnected = false
            self.isReconnecting = false
            self.connectionStatus = "Disconnected · Tap Reconnect"
            self.errorBanner = "Could not reconnect to \(host.hostName): \(lastError)"
        }
        reconnectTask = task
        await task.value
    }

    func refreshWorkspace() async {
        guard let hostSession else {
            if activeHost != nil && !isReconnecting {
                await reconnectActiveHost(reason: "Reconnecting...")
            }
            return
        }
        isRefreshingWorkspace = true
        defer { isRefreshingWorkspace = false }
        do {
            let snap = try await Task.detached(priority: .userInitiated) {
                try hostSession.fetchWorkspace()
            }.value
            guard self.hostSession === hostSession else { return }
            applyWorkspaceSnapshot(snap)
            isConnected = true
        } catch {
            guard self.hostSession === hostSession else { return }
            if !hostSession.isConnected() && activeHost != nil {
                await reconnectActiveHost(reason: "Connection lost — reconnecting...")
            } else {
                errorBanner = "Workspace sync failed: \(error.localizedDescription)"
            }
        }
    }

    private func applyWorkspaceSnapshot(_ snap: FfiWorkspaceSnapshot) {
        desktopActiveTabId = snap.desktopActiveTabId
        routes = snap.routes
        tabs = snap.tabs.map { tab in
            MobileTabItem(
                id: tab.tabId,
                title: tab.title,
                tag: tab.tag,
                desktopFocused: tab.desktopFocused,
                hibernated: tab.hibernated,
                panes: tab.panes.map { p in
                    MobilePaneItem(
                        id: p.paneId,
                        title: p.title,
                        cwd: p.cwd,
                        agentName: p.agent,
                        agentStatus: p.agentStatus,
                        agentDetail: p.agentDetail,
                        hasTranscript: p.hasTranscript,
                        listeningPorts: p.listeningPorts
                    )
                }
            )
        }
        if let currentId = activePane?.id,
           let updated = tabs.flatMap(\.panes).first(where: { $0.id == currentId }) {
            activePane = updated
            if updated.hasTranscript && transcriptSession == nil && hostSession != nil {
                Task { [weak self] in
                    await self?.ensureTranscriptAttached(for: updated)
                }
            }
        }
    }

    /// Explicit Handoff: switch desktop's active tab to `tabId`.
    func handoffFocusOnDesktop(tabId: String) async {
        guard let hostSession else { return }
        do {
            try await Task.detached(priority: .userInitiated) {
                try hostSession.handoffFocusDesktopTab(tabId: tabId)
            }.value
            await refreshWorkspace()
        } catch {
            errorBanner = "Handoff failed: \(error.localizedDescription)"
        }
    }

    func updateDeviceName(_ newName: String) {
        guard let client else { return }
        do {
            let saved = try client.setDeviceName(name: newName)
            self.deviceName = saved
        } catch {
            self.errorBanner = error.localizedDescription
        }
    }

    func renameHost(_ host: FfiPairedHost, newName: String) {
        guard let client else { return }
        do {
            let updated = try client.renamePairedHost(
                hostNodeId: host.hostNodeId,
                newName: newName
            )
            pairedHosts = client.listPairedHosts()
            if activeHost?.hostNodeId == updated.hostNodeId {
                activeHost = updated
            }
        } catch {
            errorBanner = error.localizedDescription
        }
    }

    func removeHost(_ host: FfiPairedHost) {
        guard let client else { return }
        if activeHost?.hostNodeId == host.hostNodeId {
            disconnect()
        }
        try? client.removePairedHost(hostNodeId: host.hostNodeId)
        pairedHosts = client.listPairedHosts()
    }

    func disconnect() {
        reconnectTask?.cancel()
        reconnectTask = nil
        workspaceEventTask?.cancel()
        workspaceEventTask = nil
        backgroundedAt = nil
        lastPaneConsumedOffset.removeAll()
        closeActivePane()
        stopPreview()
        hostSession?.disconnect()
        hostSession = nil
        activeHost = nil
        isConnected = false
        isReconnecting = false
        tabs = []
        routes = []
        desktopActiveTabId = nil
        connectionStatus = "Disconnected"
    }

    /// Opens a pane on iOS without altering the PC's active tab or PTY size.
    func openPane(_ pane: MobilePaneItem, preserveLayer: Bool = false) async {
        let savedLayer = renderLayer
        let savedReflow = reflowLines
        let savedMetal = metalFrameBytes
        let savedTranscript = transcriptEntries

        closeActivePane()
        activePane = pane
        renderLayer = preserveLayer ? savedLayer : .reflow
        if preserveLayer {
            reflowLines = savedReflow
            metalFrameBytes = savedMetal
            transcriptEntries = savedTranscript
        }

        if hostSession == nil || hostSession?.isConnected() != true {
            if activeHost != nil && !isReconnecting {
                await reconnectActiveHost(reason: "Reconnecting...")
            }
            return
        }

        guard let hostSession else { return }
        do {
            // A freshly created MobilePaneSession starts with an empty HeadlessTerminal,
            // so pass resumeOffset: 0 to receive the full VT snapshot immediately.
            let openedPane = try await Task.detached(priority: .userInitiated) {
                try hostSession.openPane(paneId: pane.id, resumeOffset: 0)
            }.value
            guard activePane?.id == pane.id else {
                openedPane.close()
                return
            }
            self.paneSession = openedPane

            if pane.hasTranscript {
                let openedTranscript = try? await Task.detached(priority: .userInitiated) {
                    try hostSession.openTranscript(paneId: pane.id, sinceSeq: 0)
                }.value
                if let openedTranscript, activePane?.id == pane.id {
                    self.transcriptSession = openedTranscript
                } else {
                    openedTranscript?.close()
                }
            }
            startPollingLoop()
        } catch {
            guard self.hostSession === hostSession, self.activePane?.id == pane.id else { return }
            if !hostSession.isConnected() && activeHost != nil && !isReconnecting {
                await reconnectActiveHost(reason: "Connection lost — reconnecting...")
            } else {
                errorBanner = "Could not attach pane #\(pane.id): \(error.localizedDescription)"
            }
        }
    }

    func ensureTranscriptAttached(for pane: MobilePaneItem) async {
        guard transcriptSession == nil,
              activePane?.id == pane.id,
              let hostSession else { return }
        let opened = try? await Task.detached(priority: .userInitiated) {
            try hostSession.openTranscript(paneId: pane.id, sinceSeq: 0)
        }.value
        guard let opened else { return }
        if activePane?.id == pane.id && transcriptSession == nil {
            self.transcriptSession = opened
            startPollingLoop()
        } else {
            opened.close()
        }
    }

    func closeActivePane() {
        pollTask?.cancel()
        pollTask = nil
        transcriptSession?.close()
        transcriptSession = nil
        paneSession?.close()
        paneSession = nil
        hasSizeLease = false
        transcriptEntries = []
        reflowLines = []
        reflowRevision = 0
        metalFrameBytes = Data()
        activePane = nil
    }

    func sendRawText(_ text: String) {
        guard let paneSession else { return }
        Task.detached(priority: .userInitiated) {
            try? paneSession.sendText(text: text)
        }
    }

    func scrollActivePane(delta: Int32) {
        guard let paneSession else { return }
        let isMetal = renderLayer == .metal
        Task.detached(priority: .userInitiated) { [weak self] in
            paneSession.scrollDisplay(delta: delta)
            guard isMetal else { return }
            let bytes = paneSession.packMetalFrame()
            guard !bytes.isEmpty else { return }
            await MainActor.run { [weak self] in
                guard let self,
                      self.paneSession === paneSession,
                      self.renderLayer == .metal else { return }
                self.metalFrameBytes = Data(bytes)
            }
        }
    }

    func sendPrompt(_ text: String, attachments: [String] = []) {
        guard let paneSession else { return }
        let agent = activePane?.agentName ?? ""
        let chunks = buildAgentSubmitBytes(
            agent: agent,
            text: text,
            attachedPaths: attachments,
            bracketedPaste: true
        )
        Task.detached(priority: .userInitiated) {
            for chunk in chunks {
                try? paneSession.sendBytes(bytes: chunk)
                try? await Task.sleep(nanoseconds: 50_000_000)
            }
        }
    }

    func sendQuickApproval(for pane: MobilePaneItem? = nil, action: FfiQuickApproval) {
        let targetPane = pane ?? activePane
        if let paneSession, targetPane?.id == activePane?.id {
            let agent = targetPane?.agentName
            Task.detached(priority: .userInitiated) {
                try? paneSession.sendQuickApproval(agent: agent, action: action)
            }
            return
        }
        guard let hostSession, let targetPane else { return }
        Task.detached(priority: .userInitiated) {
            if let transient = try? hostSession.openPane(paneId: targetPane.id, resumeOffset: 0) {
                try? transient.sendQuickApproval(agent: targetPane.agentName, action: action)
                transient.close()
            }
        }
    }

    /// Layer 3 opt-in: explicitly lease PTY dimensions for fullscreen TUI apps.
    func toggleSizeLease(cols: UInt16 = 52, rows: UInt16 = 34) {
        guard let paneSession else { return }
        if hasSizeLease {
            try? paneSession.releaseSizeLease()
            hasSizeLease = false
        } else {
            try? paneSession.takeSizeLease(cols: cols, rows: rows)
            hasSizeLease = true
        }
    }

    /// Re-sync an already-active `SizeLease` when rotating or toggling landscape chrome.
    func updateSizeLeaseIfActive(cols: UInt16, rows: UInt16) {
        guard hasSizeLease, let paneSession else { return }
        try? paneSession.takeSizeLease(cols: cols, rows: rows)
    }

    // MARK: - Live Dev Workflows (Git Diff, File Browser, @file Search, Attachment Upload, Preview)

    func fetchGitDiff(cwd: String, filePath: String? = nil) async throws -> FfiGitDiffSnapshot {
        guard let hostSession else {
            throw NSError(domain: "Anterm", code: 1, userInfo: [NSLocalizedDescriptionKey: "Not connected"])
        }
        return try await Task.detached(priority: .userInitiated) {
            try hostSession.fetchGitDiff(cwd: cwd, filePath: filePath)
        }.value
    }

    func listDirectory(path: String) async throws -> [FfiFileEntry] {
        guard let hostSession else { return [] }
        return try await Task.detached(priority: .userInitiated) {
            try hostSession.listDirectory(dirPath: path)
        }.value
    }

    func readFileText(path: String, maxBytes: UInt32 = 256 * 1024) async throws -> String {
        guard let hostSession else { return "" }
        return try await Task.detached(priority: .userInitiated) {
            try hostSession.readFileText(filePath: path, maxBytes: maxBytes)
        }.value
    }

    func searchFiles(rootDir: String, query: String, limit: UInt32 = 12) async -> [FfiFileEntry] {
        guard let hostSession else { return [] }
        let hits = try? await Task.detached(priority: .utility) {
            try hostSession.searchFiles(rootDir: rootDir, query: query, limit: limit)
        }.value
        return hits ?? []
    }

    func uploadAttachment(filename: String, mime: String, data: Data) async throws -> String {
        guard let hostSession else {
            throw NSError(domain: "Anterm", code: 1, userInfo: [NSLocalizedDescriptionKey: "Not connected"])
        }
        return try await Task.detached(priority: .userInitiated) {
            try hostSession.uploadAttachment(filename: filename, mime: mime, data: data)
        }.value
    }

    func openWebPreview(port: UInt16) async {
        guard let hostSession else { return }
        stopPreview()
        let paneId = activePane?.id
        do {
            let proxy = try await Task.detached(priority: .userInitiated) {
                try hostSession.startPreviewProxy(remotePort: port, paneId: paneId)
            }.value
            self.previewProxy = proxy
            self.activePreviewURL = URL(string: proxy.localUrl())
        } catch {
            errorBanner = "Preview port \(port) unavailable: \(error.localizedDescription)"
        }
    }

    func stopPreview() {
        previewProxy?.stop()
        previewProxy = nil
        activePreviewURL = nil
    }

    private func syncThemeFromSession() {
        guard let synced = hostSession?.currentTheme() else { return }
        applyTheme(MobileTheme(ffi: synced))
    }

    private func applyTheme(_ next: MobileTheme) {
        guard next != theme else { return }
        withAnimation(.easeInOut(duration: 0.2)) {
            theme = next
        }
    }

    private func startWorkspaceEventLoop() {
        guard let hostSession else { return }
        workspaceEventTask?.cancel()
        workspaceEventTask = Task { [weak self] in
            while !Task.isCancelled {
                let ev = await Task.detached(priority: .utility) {
                    hostSession.pollWorkspaceEvent(timeoutMs: 1500)
                }.value
                guard let self,
                      !Task.isCancelled,
                      self.hostSession === hostSession else { return }
                if let ev {
                    if ev.kind == .disconnected {
                        await self.reconnectActiveHost(reason: "Connection lost — reconnecting...")
                        return
                    }
                    if ev.kind == .themeChanged {
                        self.syncThemeFromSession()
                        continue
                    }
                    await self.refreshWorkspace()
                } else if !hostSession.isConnected() {
                    await self.reconnectActiveHost(reason: "Connection lost — reconnecting...")
                    return
                }
            }
        }
    }

    private func startPollingLoop() {
        let pane = paneSession
        let transcript = transcriptSession
        pollTask?.cancel()
        pollTask = Task { [weak self] in
            var lastMetalRevision: UInt64 = .max
            var lastReflowRevision: UInt64 = .max
            while !Task.isCancelled {
                guard let self else { return }
                if let transcript {
                    let batch = await Task.detached(priority: .utility) {
                        transcript.pollBatch(timeoutMs: 60)
                    }.value
                    guard !Task.isCancelled, self.transcriptSession === transcript else { return }
                    if let batch {
                        if batch.reset {
                            self.transcriptEntries = batch.entries
                        } else {
                            self.transcriptEntries.append(contentsOf: batch.entries)
                        }
                    }
                }
                guard !Task.isCancelled else { return }
                if let pane {
                    // Exit immediately if the user closed/switched away from this pane;
                    // never treat a user-initiated closeActivePane() as a dropped P2P link.
                    guard self.paneSession === pane, let currentPane = self.activePane else { return }
                    if !pane.isAlive() {
                        if let host = self.hostSession, host.isConnected() {
                            await self.openPane(currentPane, preserveLayer: true)
                        } else if self.activeHost != nil {
                            await self.reconnectActiveHost(reason: "Session interrupted — reconnecting...")
                        }
                        return
                    }
                    self.lastPaneConsumedOffset[pane.paneId()] = pane.consumedOffset()
                    let currentLayer = self.renderLayer
                    let revision = pane.gridRevision()
                    if currentLayer == .metal && revision != lastMetalRevision {
                        let bytes = await Task.detached(priority: .userInitiated) {
                            pane.packMetalFrame()
                        }.value
                        guard !Task.isCancelled, self.paneSession === pane else { return }
                        if !bytes.isEmpty {
                            self.metalFrameBytes = Data(bytes)
                            lastMetalRevision = revision
                        }
                    } else if currentLayer == .reflow && revision != lastReflowRevision {
                        // Pass targetCols == 0 so Rust unwraps desktop WRAPLINEs cleanly and
                        // SwiftUI/CoreText wraps once to the exact iPhone viewport width.
                        let lines = await Task.detached(priority: .utility) {
                            pane.reflowLines(targetCols: 0, maxLines: 500)
                        }.value
                        guard !Task.isCancelled, self.paneSession === pane else { return }
                        self.reflowLines = lines
                        self.reflowRevision = revision
                        lastReflowRevision = revision
                    }
                    self.hasSizeLease = pane.hasSizeLease()
                }
                try? await Task.sleep(nanoseconds: 50_000_000)
            }
        }
    }
}
