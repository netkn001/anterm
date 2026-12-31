import Foundation
import Network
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
    @Published var showReconnectingBanner: Bool = false
    @Published var connectionStatus: String = "Disconnected"
    @Published var errorBanner: String?

    @Published var tabs: [MobileTabItem] = []
    @Published var routes: [FfiRemoteRoute] = []
    @Published var desktopActiveTabId: String?
    @Published var selectedTag: String? = nil
    @Published var isRefreshingWorkspace: Bool = false

    @Published var activePane: MobilePaneItem?
    @Published var renderLayer: PaneRenderLayer = .reflow {
        didSet {
            if oldValue != renderLayer {
                refreshActiveLayerOutput()
            }
        }
    }
    @Published var transcriptEntries: [FfiTranscriptEntry] = []
    @Published var isLoadingTranscript: Bool = false
    @Published var reflowLines: [FfiReflowLine] = []
    @Published var reflowRevision: UInt64 = 0
    @Published var hasReceivedPaneFrame: Bool = false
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
    private var panePollTask: Task<Void, Never>?
    private var transcriptPollTask: Task<Void, Never>?
    private var workspaceEventTask: Task<Void, Never>?
    private var reconnectTask: Task<Void, Never>?
    private var reconnectBannerTask: Task<Void, Never>?
    private var backgroundedAt: Date?
    private var isInBackground: Bool = false
    private var lastTranscriptNextSeq: [UInt64: UInt64] = [:]
    private var lastTranscriptSessionId: [UInt64: String] = [:]
    private var lastRenderedReflowRevision: UInt64 = .max
    private var lastRenderedMetalRevision: UInt64 = .max
    private var connectGeneration: UInt64 = 0
    private var previewRequestGeneration: UInt64 = 0
    private var pathMonitor: NWPathMonitor?
    private var lastPathSignature: String?

    private static let maxTranscriptEntries = 2_000

    init() {
        bootstrapClient()
        startNetworkMonitor()
    }

    deinit {
        pathMonitor?.cancel()
    }

    private func startNetworkMonitor() {
        let monitor = NWPathMonitor()
        monitor.pathUpdateHandler = { [weak self] path in
            let isSatisfied = path.status == .satisfied
            let iface: String
            if path.usesInterfaceType(.wifi) {
                iface = "wifi"
            } else if path.usesInterfaceType(.cellular) {
                iface = "cellular"
            } else if path.usesInterfaceType(.wiredEthernet) {
                iface = "wired"
            } else {
                iface = "other"
            }
            let signature = "\(isSatisfied)-\(iface)"
            Task { @MainActor [weak self] in
                guard let self else { return }
                let previous = self.lastPathSignature
                self.lastPathSignature = signature
                guard previous != nil, previous != signature else { return }
                guard !self.isInBackground else { return }

                if isSatisfied {
                    if self.activeHost != nil
                        && !self.isConnected
                        && !self.isConnecting
                        && !self.isReconnecting {
                        await self.reconnectActiveHost(
                            reason: "Network restored — reconnecting..."
                        )
                    } else if self.isConnected, let session = self.hostSession {
                        Task.detached(priority: .utility) {
                            session.notifyNetworkChange()
                        }
                    }
                }
            }
        }
        monitor.start(queue: DispatchQueue(label: "dev.anterm.mobile.netmon", qos: .utility))
        self.pathMonitor = monitor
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
        connectGeneration &+= 1
        let generation = connectGeneration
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
            guard self.connectGeneration == generation else {
                session.disconnect()
                return
            }
            self.hostSession = session
            self.activeHost = host
            self.isConnected = true
            self.isReconnecting = false
            self.connectionStatus = "Connected · E2EE QUIC"
            syncThemeFromSession()
            await refreshWorkspace()
            startWorkspaceEventLoop()
        } catch {
            guard self.connectGeneration == generation else { return }
            self.isConnected = false
            self.connectionStatus = "Disconnected"
            self.errorBanner = error.localizedDescription
        }
    }

    /// Called when iOS moves the app into background: pause polling tasks and
    /// close the transcript stream cleanly while preserving in-memory terminal
    /// state and transcript cursors so returning to foreground resumes
    /// incrementally without flashing old history or leaving the host polling.
    func handleEnterBackground() {
        isInBackground = true
        guard activeHost != nil else { return }
        backgroundedAt = Date()
        panePollTask?.cancel()
        panePollTask = nil
        transcriptPollTask?.cancel()
        transcriptPollTask = nil
        transcriptSession?.close()
        transcriptSession = nil
        workspaceEventTask?.cancel()
        workspaceEventTask = nil
        reconnectBannerTask?.cancel()
        reconnectBannerTask = nil
    }

    /// Called on `UIApplication.willEnterForegroundNotification` (early, during
    /// the app-switch animation) and on `scenePhase == .active`. Brief
    /// `.inactive -> .active` transitions (Control Center, Notification Center,
    /// PhotosPicker) never enter `.background`, so live sessions stay untouched.
    func handleReturnToForeground(fromWillEnterForeground: Bool = false) async {
        isInBackground = false
        guard let host = activeHost, !isConnecting else { return }

        guard let bgAt = backgroundedAt else {
            // Either `willEnterForeground` already started recovery for this wake,
            // or this was a brief `.inactive -> .active` system overlay.
            if let existing = reconnectTask {
                await existing.value
                return
            }
            if hostSession == nil || !isConnected {
                await reconnectActiveHost(reason: "Reconnecting to \(host.hostName)...")
            } else if !fromWillEnterForeground {
                if workspaceEventTask == nil {
                    startWorkspaceEventLoop()
                }
                if paneSession != nil && panePollTask == nil {
                    startPanePollingLoop()
                }
                if transcriptSession != nil && transcriptPollTask == nil {
                    startTranscriptPollingLoop(replaceOnFirstBatch: false)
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

        // iOS typically suspends background sockets within 5-15s and iroh direct
        // paths time out after 15s; past 20s skip probing a likely-dead socket
        // and reconnect immediately with delta pane/transcript resume.
        guard awaySeconds < 20,
              let session = hostSession,
              session.isConnected() else {
            await reconnectActiveHost(reason: "Resuming \(host.hostName)...")
            return
        }

        let alive = await Task.detached(priority: .userInitiated) {
            session.probeAlive(timeoutMs: 700)
        }.value

        guard activeHost?.hostNodeId == host.hostNodeId,
              self.hostSession === session else { return }

        if !alive {
            await reconnectActiveHost(reason: "Resuming \(host.hostName)...")
            return
        }

        isConnected = true
        isReconnecting = false
        showReconnectingBanner = false
        connectionStatus = "Connected · E2EE QUIC"
        syncThemeFromSession()
        startWorkspaceEventLoop()

        // Refresh workspace metadata in the background without blocking the active pane.
        Task { [weak self] in
            await self?.refreshWorkspace()
        }

        if let pane = activePane {
            if let existingPane = paneSession, existingPane.isAlive() {
                startPanePollingLoop()
                if pane.hasTranscript {
                    if let existingTranscript = transcriptSession, existingTranscript.isAlive() {
                        startTranscriptPollingLoop(replaceOnFirstBatch: false)
                    } else {
                        await attachTranscript(for: pane, on: session)
                    }
                }
            } else {
                await resumeOrOpenActivePane(pane, reusing: paneSession)
            }
        }
    }

    /// Tear down dead/suspended QUIC sockets and transparently re-establish the
    /// E2EE session + active pane stream using delta resume, keeping the
    /// existing `HeadlessTerminal` and visible records intact so the user never
    /// sees a blank screen or older scrollback jump.
    func reconnectActiveHost(
        reason: String = "Reconnecting...",
        showBannerImmediately: Bool = false
    ) async {
        if let existing = reconnectTask {
            await existing.value
            return
        }
        guard let client, let host = activeHost else { return }

        let task = Task { @MainActor [weak self] in
            guard let self else { return }
            defer {
                self.reconnectTask = nil
                self.reconnectBannerTask?.cancel()
                self.reconnectBannerTask = nil
            }

            // Preserve the active pane's HeadlessTerminal so we can catch up via
            // ObserveSince delta replay instead of re-downloading full scrollback.
            let preservedPane = self.paneSession
            preservedPane?.pauseStream()

            self.workspaceEventTask?.cancel()
            self.workspaceEventTask = nil
            self.panePollTask?.cancel()
            self.panePollTask = nil
            self.transcriptPollTask?.cancel()
            self.transcriptPollTask = nil
            self.transcriptSession?.close()
            self.transcriptSession = nil
            self.stopPreview()
            self.hostSession?.disconnect()
            self.hostSession = nil

            self.isConnected = false
            self.isReconnecting = true
            self.connectionStatus = reason
            self.scheduleReconnectingBanner(immediately: showBannerImmediately)

            // Progressive fast-fail timeouts so a transient post-wake iOS network
            // hiccup retries in milliseconds instead of stalling for 12s.
            let attempts: [(delayNs: UInt64, timeoutMs: UInt64)] = [
                (0, 4_000),
                (250_000_000, 6_000),
                (750_000_000, 10_000),
            ]
            var lastError: String = "Connection timed out"

            for (attemptIdx, attempt) in attempts.enumerated() {
                guard !Task.isCancelled, self.activeHost?.hostNodeId == host.hostNodeId else {
                    self.isReconnecting = false
                    self.showReconnectingBanner = false
                    return
                }
                if attempt.delayNs > 0 {
                    self.connectionStatus = "Reconnecting (\(attemptIdx + 1)/\(attempts.count))..."
                    try? await Task.sleep(nanoseconds: attempt.delayNs)
                }
                guard !Task.isCancelled, self.activeHost?.hostNodeId == host.hostNodeId else {
                    self.isReconnecting = false
                    self.showReconnectingBanner = false
                    return
                }
                do {
                    let timeoutMs = attempt.timeoutMs
                    let session = try await Task.detached(priority: .userInitiated) {
                        try client.connectHostWithTimeout(
                            hostNodeId: host.hostNodeId,
                            timeoutMs: timeoutMs
                        )
                    }.value
                    guard !Task.isCancelled, self.activeHost?.hostNodeId == host.hostNodeId else {
                        session.disconnect()
                        self.isReconnecting = false
                        self.showReconnectingBanner = false
                        return
                    }
                    self.hostSession = session
                    self.isConnected = true
                    self.isReconnecting = false
                    self.showReconnectingBanner = false
                    self.errorBanner = nil
                    self.connectionStatus = "Connected · E2EE QUIC"
                    self.syncThemeFromSession()
                    self.startWorkspaceEventLoop()

                    // Run workspace sync and active-pane delta resume in parallel so
                    // the active terminal updates in ~1 RTT without waiting on PaneProcs.
                    let workspaceSync = Task { [weak self] in
                        await self?.refreshWorkspace()
                    }
                    if let currentPane = self.activePane {
                        let reusable = preservedPane?.paneId() == currentPane.id ? preservedPane : nil
                        if reusable == nil {
                            preservedPane?.close()
                        }
                        await self.resumeOrOpenActivePane(currentPane, reusing: reusable)
                    } else {
                        preservedPane?.close()
                        await workspaceSync.value
                    }
                    return
                } catch {
                    lastError = error.localizedDescription
                }
            }

            preservedPane?.close()
            self.isConnected = false
            self.isReconnecting = false
            self.showReconnectingBanner = true
            self.connectionStatus = "Disconnected · Tap Reconnect"
            self.errorBanner = "Could not reconnect to \(host.hostName): \(lastError)"
        }
        reconnectTask = task
        await task.value
    }

    private func scheduleReconnectingBanner(immediately: Bool) {
        reconnectBannerTask?.cancel()
        if immediately {
            showReconnectingBanner = true
            return
        }
        showReconnectingBanner = false
        reconnectBannerTask = Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: 300_000_000)
            guard !Task.isCancelled, let self, self.isReconnecting else { return }
            withAnimation(.easeInOut(duration: 0.18)) {
                self.showReconnectingBanner = true
            }
        }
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
        connectGeneration &+= 1
        reconnectTask?.cancel()
        reconnectTask = nil
        reconnectBannerTask?.cancel()
        reconnectBannerTask = nil
        workspaceEventTask?.cancel()
        workspaceEventTask = nil
        backgroundedAt = nil
        lastTranscriptNextSeq.removeAll()
        lastTranscriptSessionId.removeAll()
        closeActivePane()
        stopPreview()
        hostSession?.disconnect()
        hostSession = nil
        activeHost = nil
        isConnected = false
        isReconnecting = false
        showReconnectingBanner = false
        tabs = []
        routes = []
        desktopActiveTabId = nil
        connectionStatus = "Disconnected"
    }

    /// Opens a pane on iOS without altering the PC's active tab or PTY size.
    func openPane(_ pane: MobilePaneItem, preserveLayer: Bool = false) async {
        if preserveLayer, activePane?.id == pane.id {
            await resumeOrOpenActivePane(pane, reusing: paneSession)
            return
        }

        closeActivePane()
        activePane = pane
        renderLayer = .reflow

        if let existingReconnect = reconnectTask {
            await existingReconnect.value
            // If reconnect already attached this pane while we awaited, don't reopen it.
            if activePane?.id != pane.id || paneSession?.paneId() == pane.id && paneSession?.isAlive() == true {
                return
            }
        }

        if hostSession == nil || hostSession?.isConnected() != true {
            if activeHost != nil && !isReconnecting {
                await reconnectActiveHost(reason: "Reconnecting...")
            }
            return
        }

        await resumeOrOpenActivePane(pane, reusing: nil)
    }

    /// Attach or delta-resume `pane` on the active `hostSession`, opening the VT
    /// pane stream and (when applicable) the structured transcript stream
    /// concurrently so neither stream blocks the other.
    private func resumeOrOpenActivePane(
        _ pane: MobilePaneItem,
        reusing existingPane: MobilePaneSession?
    ) async {
        guard let hostSession, activePane?.id == pane.id else { return }

        if pane.hasTranscript {
            let sessionForTranscript = hostSession
            Task { [weak self] in
                await self?.attachTranscript(for: pane, on: sessionForTranscript)
            }
        }

        do {
            let openedPane: MobilePaneSession
            if let existingPane, existingPane.paneId() == pane.id {
                openedPane = try await Task.detached(priority: .userInitiated) {
                    try hostSession.resumePane(existing: existingPane)
                }.value
            } else {
                openedPane = try await Task.detached(priority: .userInitiated) {
                    try hostSession.openPane(paneId: pane.id, resumeOffset: 0)
                }.value
            }

            guard activePane?.id == pane.id, self.hostSession === hostSession else {
                openedPane.close()
                return
            }
            self.paneSession = openedPane
            startPanePollingLoop()
        } catch {
            guard self.hostSession === hostSession, self.activePane?.id == pane.id else { return }
            if !hostSession.isConnected() && activeHost != nil && !isReconnecting {
                await reconnectActiveHost(reason: "Connection lost — reconnecting...")
            } else {
                errorBanner = "Could not attach pane #\(pane.id): \(error.localizedDescription)"
            }
        }
    }

    private func attachTranscript(
        for pane: MobilePaneItem,
        on hostSession: MobileHostSession,
        forceFromStart: Bool = false
    ) async {
        guard activePane?.id == pane.id, self.hostSession === hostSession else { return }
        if !forceFromStart, let existing = transcriptSession, existing.isAlive() {
            if transcriptPollTask == nil {
                startTranscriptPollingLoop(replaceOnFirstBatch: false)
            }
            return
        }

        let sinceSeq: UInt64 = forceFromStart ? 0 : (lastTranscriptNextSeq[pane.id] ?? 0)
        if transcriptEntries.isEmpty {
            isLoadingTranscript = true
        }
        let opened = try? await Task.detached(priority: .userInitiated) {
            try hostSession.openTranscript(paneId: pane.id, sinceSeq: sinceSeq)
        }.value

        guard let opened else {
            isLoadingTranscript = false
            return
        }
        guard activePane?.id == pane.id, self.hostSession === hostSession else {
            opened.close()
            return
        }
        transcriptPollTask?.cancel()
        transcriptPollTask = nil
        transcriptSession?.close()
        transcriptSession = opened
        startTranscriptPollingLoop(replaceOnFirstBatch: sinceSeq == 0)
    }

    func ensureTranscriptAttached(for pane: MobilePaneItem) async {
        guard activePane?.id == pane.id, let hostSession else { return }
        await attachTranscript(for: pane, on: hostSession)
    }

    func closeActivePane() {
        panePollTask?.cancel()
        panePollTask = nil
        transcriptPollTask?.cancel()
        transcriptPollTask = nil
        transcriptSession?.close()
        transcriptSession = nil
        paneSession?.close()
        paneSession = nil
        stopPreview()
        hasSizeLease = false
        isLoadingTranscript = false
        hasReceivedPaneFrame = false
        lastRenderedReflowRevision = .max
        lastRenderedMetalRevision = .max
        if let prevId = activePane?.id {
            lastTranscriptNextSeq.removeValue(forKey: prevId)
            lastTranscriptSessionId.removeValue(forKey: prevId)
        }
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
        let generation = previewRequestGeneration
        let paneId = activePane?.id
        do {
            let proxy = try await Task.detached(priority: .userInitiated) {
                try hostSession.startPreviewProxy(remotePort: port, paneId: paneId)
            }.value
            guard self.hostSession === hostSession,
                  self.previewRequestGeneration == generation else {
                proxy.stop()
                return
            }
            self.previewProxy = proxy
            self.activePreviewURL = URL(string: proxy.localUrl())
        } catch {
            guard self.hostSession === hostSession,
                  self.previewRequestGeneration == generation else { return }
            errorBanner = "Preview port \(port) unavailable: \(error.localizedDescription)"
        }
    }

    func stopPreview() {
        previewRequestGeneration &+= 1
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

    private func refreshActiveLayerOutput() {
        if renderLayer == .transcript {
            if let pane = activePane {
                Task { [weak self] in
                    await self?.ensureTranscriptAttached(for: pane)
                }
            }
            return
        }
        guard let pane = paneSession else { return }
        let revision = pane.gridRevision()
        guard revision > 0 else { return }
        Task { [weak self] in
            await self?.renderPaneSnapshot(pane: pane, revision: revision)
        }
    }

    private func renderPaneSnapshot(pane: MobilePaneSession, revision: UInt64) async {
        guard revision > 0, self.paneSession === pane else { return }
        let layer = self.renderLayer
        if layer == .metal && revision != self.lastRenderedMetalRevision {
            let bytes = await Task.detached(priority: .userInitiated) {
                pane.packMetalFrame()
            }.value
            guard !Task.isCancelled, self.paneSession === pane else { return }
            if !bytes.isEmpty {
                self.metalFrameBytes = Data(bytes)
                self.lastRenderedMetalRevision = revision
                self.hasReceivedPaneFrame = true
            }
        } else if layer == .reflow && revision != self.lastRenderedReflowRevision {
            // Pass targetCols == 0 so Rust unwraps desktop WRAPLINEs cleanly and
            // SwiftUI/CoreText wraps once to the exact iPhone viewport width.
            let lines = await Task.detached(priority: .userInitiated) {
                pane.reflowLines(targetCols: 0, maxLines: 500)
            }.value
            guard !Task.isCancelled, self.paneSession === pane else { return }
            self.reflowLines = lines
            self.reflowRevision = revision
            self.lastRenderedReflowRevision = revision
            self.hasReceivedPaneFrame = true
        }
    }

    private func startPanePollingLoop() {
        guard let pane = paneSession else { return }
        panePollTask?.cancel()
        panePollTask = Task { [weak self] in
            guard let self else { return }
            var observedRevision = pane.gridRevision()

            if observedRevision > 0 {
                await self.renderPaneSnapshot(pane: pane, revision: observedRevision)
            }

            while !Task.isCancelled {
                guard self.paneSession === pane, let currentPane = self.activePane else { return }
                if !pane.isAlive() {
                    if let host = self.hostSession, host.isConnected() {
                        await self.resumeOrOpenActivePane(currentPane, reusing: pane)
                    } else if self.activeHost != nil {
                        await self.reconnectActiveHost(reason: "Session interrupted — reconnecting...")
                    }
                    return
                }

                let nextRevision = await Task.detached(priority: .userInitiated) {
                    pane.waitForGridChange(lastRevision: observedRevision, timeoutMs: 250)
                }.value
                guard !Task.isCancelled, self.paneSession === pane else { return }

                self.hasSizeLease = pane.hasSizeLease()
                if nextRevision > 0
                    && (nextRevision != observedRevision || !self.hasReceivedPaneFrame) {
                    observedRevision = nextRevision
                    await self.renderPaneSnapshot(pane: pane, revision: nextRevision)
                }
            }
        }
    }

    private func startTranscriptPollingLoop(replaceOnFirstBatch: Bool) {
        guard let transcript = transcriptSession else { return }
        transcriptPollTask?.cancel()
        transcriptPollTask = Task { [weak self] in
            var pendingReplace = replaceOnFirstBatch
            while !Task.isCancelled {
                let batch = await Task.detached(priority: .utility) {
                    transcript.pollBatch(timeoutMs: 250)
                }.value
                guard let self,
                      !Task.isCancelled,
                      self.transcriptSession === transcript else { return }
                if let batch {
                    let didSwitchSession = self.applyTranscriptBatch(
                        batch,
                        replaceExisting: pendingReplace
                    )
                    if batch.available {
                        pendingReplace = false
                    }
                    if didSwitchSession,
                       let pane = self.activePane,
                       let hostSession = self.hostSession {
                        await self.attachTranscript(
                            for: pane,
                            on: hostSession,
                            forceFromStart: true
                        )
                        return
                    }
                } else if !transcript.isAlive() {
                    return
                }
            }
        }
    }

    @discardableResult
    private func applyTranscriptBatch(
        _ batch: FfiTranscriptBatch,
        replaceExisting: Bool
    ) -> Bool {
        guard batch.available else {
            isLoadingTranscript = false
            return false
        }
        isLoadingTranscript = false

        // If we resumed with sinceSeq > 0 and the agent started a brand-new
        // conversation while we were away, trigger a clean reload from seq 0.
        if !replaceExisting,
           !batch.reset,
           let prevSession = lastTranscriptSessionId[batch.paneId],
           let nextSession = batch.sessionId,
           prevSession != nextSession {
            lastTranscriptSessionId[batch.paneId] = nextSession
            lastTranscriptNextSeq[batch.paneId] = 0
            return true
        }

        if let sid = batch.sessionId {
            lastTranscriptSessionId[batch.paneId] = sid
        }
        lastTranscriptNextSeq[batch.paneId] = batch.nextSeq

        if batch.reset || replaceExisting {
            self.transcriptEntries = batch.entries
        } else if !batch.entries.isEmpty {
            if let lastSeq = self.transcriptEntries.last?.seq {
                let strictlyNewer = batch.entries.filter { $0.seq > lastSeq }
                if !strictlyNewer.isEmpty {
                    self.transcriptEntries.append(contentsOf: strictlyNewer)
                }
            } else {
                self.transcriptEntries = batch.entries
            }
        }
        let overflow = self.transcriptEntries.count - Self.maxTranscriptEntries
        if overflow > 0 {
            self.transcriptEntries.removeFirst(overflow)
        }
        return false
    }
}
