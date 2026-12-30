import SwiftUI

struct WorkbenchView: View {
    @EnvironmentObject private var store: MobileWorkbenchStore
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @State private var selectedPaneForNav: MobilePaneItem?
    @State private var expandedTabIds: Set<String> = []
    @State private var hostBeingRenamed: FfiPairedHost?
    @State private var renameDraft: String = ""

    private var isCompactHeight: Bool {
        verticalSizeClass == .compact
    }

    private var theme: MobileTheme {
        store.theme
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: isCompactHeight ? 14 : 24) {
                if let err = store.errorBanner {
                    errorBannerView(err)
                }

                if store.activeHost == nil {
                    pairedHostsLandingSection
                } else {
                    if store.showReconnectingBanner || (!store.isConnected && !store.isReconnecting) {
                        connectionAlertStrip
                    }

                    if !store.routes.isEmpty {
                        routesBar
                    }

                    if !store.agentSessions.isEmpty {
                        activeAgentsSection
                    } else if let focusedTab = store.desktopFocusedTab,
                              let focusedPane = store.primaryPane(for: focusedTab) {
                        desktopFocusHeroSection(tab: focusedTab, pane: focusedPane)
                    }

                    workspacesSection
                }
            }
            .padding(.horizontal, 16)
            .padding(.top, isCompactHeight ? 10 : 18)
            .padding(.bottom, isCompactHeight ? 16 : 32)
        }
        .refreshable {
            await store.refreshWorkspace()
        }
        .foregroundStyle(theme.foreground)
        .background(theme.canvasBackground.ignoresSafeArea())
        .toolbarColorScheme(theme.colorScheme, for: .navigationBar)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                if store.activeHost != nil {
                    hostToolbarSelector
                }
            }
            ToolbarItemGroup(placement: .topBarTrailing) {
                if store.activeHost != nil {
                    Button {
                        Task { await store.refreshWorkspace() }
                    } label: {
                        Image(systemName: "arrow.clockwise")
                            .font(.subheadline.weight(.medium))
                    }
                    .disabled(store.isRefreshingWorkspace)
                    .accessibilityLabel("Refresh Workspace")
                }

                if store.activeHost != nil || !store.pairedHosts.isEmpty {
                    Button {
                        store.showPairingSheet = true
                    } label: {
                        Image(systemName: "qrcode.viewfinder")
                            .font(.subheadline.weight(.medium))
                    }
                    .accessibilityLabel("Pair Desktop")
                }
            }
        }
        .sheet(isPresented: $store.showPairingSheet) {
            PairingView()
                .environmentObject(store)
                .preferredColorScheme(theme.colorScheme)
                .tint(theme.accent)
        }
        .navigationDestination(item: $selectedPaneForNav) { pane in
            ActivePaneView(pane: pane)
                .environmentObject(store)
        }
        .alert(
            "Rename Host",
            isPresented: Binding(
                get: { hostBeingRenamed != nil },
                set: { if !$0 { hostBeingRenamed = nil } }
            )
        ) {
            TextField("e.g. Office MacBook Pro", text: $renameDraft)
            Button("Cancel", role: .cancel) {
                hostBeingRenamed = nil
            }
            Button("Save") {
                if let target = hostBeingRenamed {
                    let trimmed = renameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                    if !trimmed.isEmpty {
                        store.renameHost(target, newName: trimmed)
                    }
                }
                hostBeingRenamed = nil
            }
        } message: {
            Text("Give this computer a recognizable name across your paired hosts.")
        }
    }

    // MARK: - Top Navigation Host Selector (Connected)

    @ViewBuilder
    private var hostToolbarSelector: some View {
        if let active = store.activeHost {
            Menu {
                Text(store.connectionStatus)

                if !store.isConnected && !store.isReconnecting {
                    Button {
                        Task {
                            await store.reconnectActiveHost(
                                reason: "Reconnecting...",
                                showBannerImmediately: true
                            )
                        }
                    } label: {
                        Label("Reconnect", systemImage: "arrow.triangle.2.circlepath")
                    }
                }

                Button {
                    renameDraft = active.hostName
                    hostBeingRenamed = active
                } label: {
                    Label("Rename Host", systemImage: "pencil")
                }

                if store.pairedHosts.count > 1 {
                    Menu {
                        ForEach(store.pairedHosts, id: \.hostNodeId) { host in
                            Button {
                                if host.hostNodeId != active.hostNodeId {
                                    Task { await store.connect(host: host) }
                                }
                            } label: {
                                if host.hostNodeId == active.hostNodeId {
                                    Label(host.hostName, systemImage: "checkmark")
                                } else {
                                    Text(host.hostName)
                                }
                            }
                        }
                    } label: {
                        Label("Switch Host", systemImage: "desktopcomputer")
                    }
                }

                Button {
                    store.showPairingSheet = true
                } label: {
                    Label("Pair New Host", systemImage: "qrcode.viewfinder")
                }

                Divider()

                Button(role: .destructive) {
                    store.disconnect()
                } label: {
                    Label("Disconnect", systemImage: "eject")
                }
            } label: {
                HStack(spacing: 6) {
                    Circle()
                        .fill(connectionDotColor)
                        .frame(width: 7.5, height: 7.5)
                    Text(active.hostName)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(theme.foreground)
                        .lineLimit(1)
                    Image(systemName: "chevron.down")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(theme.mutedForeground)
                }
                .padding(.horizontal, 11)
                .padding(.vertical, 5.5)
                .background(
                    theme.subtleSurface.opacity(theme.isDark ? 0.55 : 0.65),
                    in: Capsule()
                )
            }
        }
    }

    private var connectionDotColor: Color {
        guard store.activeHost != nil else { return theme.mutedForeground }
        if store.isConnected { return theme.success }
        if store.isReconnecting { return theme.warning }
        return theme.danger
    }

    // MARK: - Inline Banners (only visible when needed)

    private var connectionAlertStrip: some View {
        HStack(spacing: 10) {
            if store.isReconnecting {
                ProgressView()
                    .controlSize(.small)
                Text(store.connectionStatus)
                    .font(.footnote.weight(.medium))
                    .foregroundStyle(theme.warning)
                Spacer()
            } else {
                Image(systemName: "wifi.exclamationmark")
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(theme.warning)
                Text(store.connectionStatus)
                    .font(.footnote.weight(.medium))
                    .foregroundStyle(theme.warning)
                Spacer()
                Button("Reconnect") {
                    Task {
                        await store.reconnectActiveHost(
                            reason: "Reconnecting...",
                            showBannerImmediately: true
                        )
                    }
                }
                .font(.caption.weight(.semibold))
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(
            theme.warning.opacity(theme.isDark ? 0.14 : 0.10),
            in: RoundedRectangle(cornerRadius: 12, style: .continuous)
        )
    }

    private func errorBannerView(_ err: String) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(theme.warning)
            Text(err)
                .font(.footnote)
                .lineLimit(3)
            Spacer()
            Button("Dismiss") { store.errorBanner = nil }
                .font(.caption.weight(.medium))
        }
        .padding(12)
        .background(
            theme.warning.opacity(theme.isDark ? 0.14 : 0.12),
            in: RoundedRectangle(cornerRadius: 12, style: .continuous)
        )
    }

    private var routesBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(store.routes, id: \.key) { route in
                    HStack(spacing: 5) {
                        Circle()
                            .fill(route.connected ? theme.success : theme.mutedForeground.opacity(0.6))
                            .frame(width: 6, height: 6)
                        Text(route.hostLabel)
                            .font(.caption.weight(.medium))
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(theme.subtleSurface.opacity(0.8), in: Capsule())
                }
            }
        }
    }

    // MARK: - Launch Screen (App Home when Disconnected)

    private var pairedHostsLandingSection: some View {
        VStack(alignment: .leading, spacing: 22) {
            // Balanced brand welcome header so the launch screen has presence & clear hierarchy.
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 10) {
                    ZStack {
                        RoundedRectangle(cornerRadius: 12, style: .continuous)
                            .fill(theme.accent.opacity(theme.isDark ? 0.22 : 0.14))
                            .frame(width: 42, height: 42)
                        Image(systemName: "terminal.fill")
                            .font(.system(size: 18, weight: .semibold))
                            .foregroundStyle(theme.accent)
                    }
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Anterm")
                            .font(.title2.weight(.bold))
                            .foregroundStyle(theme.foreground)
                        Text("Remote terminals & coding agents")
                            .font(.subheadline)
                            .foregroundStyle(theme.mutedForeground)
                    }
                }
            }
            .padding(.horizontal, 2)

            VStack(alignment: .leading, spacing: 10) {
                sectionHeader(
                    title: "COMPUTERS",
                    count: store.pairedHosts.isEmpty ? nil : store.pairedHosts.count,
                    accentColor: nil
                )

                if store.pairedHosts.isEmpty {
                    VStack(spacing: 14) {
                        ZStack {
                            Circle()
                                .fill(theme.accent.opacity(theme.isDark ? 0.18 : 0.12))
                                .frame(width: 56, height: 56)
                            Image(systemName: "desktopcomputer")
                                .font(.title2.weight(.medium))
                                .foregroundStyle(theme.accent)
                        }
                        VStack(spacing: 4) {
                            Text("No Paired Computers")
                                .font(.headline.weight(.semibold))
                            Text("Scan the QR code from Anterm Desktop (Settings → Mobile) or `anterm-server pair`.")
                                .font(.subheadline)
                                .foregroundStyle(theme.mutedForeground)
                                .multilineTextAlignment(.center)
                        }
                        Button {
                            store.showPairingSheet = true
                        } label: {
                            Label("Pair Computer", systemImage: "qrcode.viewfinder")
                                .font(.subheadline.weight(.semibold))
                                .frame(maxWidth: .infinity)
                                .padding(.vertical, 4)
                        }
                        .buttonStyle(.borderedProminent)
                        .padding(.top, 4)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 28)
                    .padding(.horizontal, 20)
                    .background(
                        theme.isDark ? theme.cardBackground : theme.elevatedSurface,
                        in: RoundedRectangle(cornerRadius: 16, style: .continuous)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 16, style: .continuous)
                            .stroke(theme.border.opacity(0.42), lineWidth: 1)
                    )
                } else {
                    VStack(spacing: 12) {
                        ForEach(store.pairedHosts, id: \.hostNodeId) { host in
                            pairedHostCard(host)
                        }
                    }
                }
            }
        }
    }

    private func pairedHostCard(_ host: FfiPairedHost) -> some View {
        let hasRelay = !(host.relayUrl?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ?? true)
        let routeSummary = hasRelay ? "P2P · Relay Ready" : "LAN Direct"

        return Button {
            guard !store.isConnecting else { return }
            Task { await store.connect(host: host) }
        } label: {
            HStack(spacing: 14) {
                ZStack {
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .fill(theme.accent.opacity(theme.isDark ? 0.18 : 0.12))
                        .frame(width: 44, height: 44)
                    Image(systemName: "desktopcomputer")
                        .font(.system(size: 18, weight: .semibold))
                        .foregroundStyle(theme.accent)
                }

                VStack(alignment: .leading, spacing: 3) {
                    Text(host.hostName)
                        .font(.headline.weight(.semibold))
                        .foregroundStyle(theme.foreground)
                        .lineLimit(1)
                    HStack(spacing: 6) {
                        Text(routeSummary)
                            .font(.caption.weight(.medium))
                            .foregroundStyle(theme.mutedForeground)
                        Text("·")
                            .font(.caption)
                            .foregroundStyle(theme.mutedForeground.opacity(0.6))
                        Text(String(host.hostNodeId.prefix(10)) + "…")
                            .font(.system(.caption, design: .monospaced))
                            .foregroundStyle(theme.mutedForeground.opacity(0.85))
                    }
                    .lineLimit(1)
                }

                Spacer(minLength: 8)

                if store.isConnecting {
                    ProgressView()
                        .controlSize(.small)
                } else {
                    Text("Connect")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(theme.onAccent)
                        .padding(.horizontal, 14)
                        .padding(.vertical, 8)
                        .background(theme.accent, in: Capsule())
                }
            }
            .padding(16)
            .background(
                theme.isDark ? theme.cardBackground : theme.elevatedSurface,
                in: RoundedRectangle(cornerRadius: 16, style: .continuous)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 16, style: .continuous)
                    .stroke(theme.border.opacity(0.45), lineWidth: 1)
            )
            .shadow(
                color: theme.isDark ? Color.clear : theme.shadowColor.opacity(0.45),
                radius: 7,
                y: 2
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(store.isConnecting)
        .contextMenu {
            Button {
                renameDraft = host.hostName
                hostBeingRenamed = host
            } label: {
                Label("Rename Host", systemImage: "pencil")
            }
            Button("Forget Host", role: .destructive) {
                store.removeHost(host)
            }
        }
    }

    // MARK: - Hero Section: Active Coding Agents (Balanced Medium Scale)

    private var activeAgentsSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            sectionHeader(
                title: store.waitingPanes.isEmpty ? "Agents" : "Needs Attention",
                count: store.agentSessions.count,
                accentColor: store.waitingPanes.isEmpty ? nil : theme.warning,
                prominent: true
            )

            ForEach(store.agentSessions) { session in
                agentHeroCard(session: session)
            }
        }
    }

    private func agentHeroCard(session: MobileAgentSession) -> some View {
        let tab = session.tab
        let pane = session.pane
        let agentLabel = pane.agentName.map(MobileDisplayFormat.agentDisplayName) ?? "Agent"
        let isWaiting = pane.agentStatus == .waiting
        let isWorking = pane.agentStatus == .working
        let statusTint: Color = switch pane.agentStatus {
        case .waiting: theme.warning
        case .working: theme.accent
        case .error: theme.danger
        case .idle: theme.mutedForeground
        }
        let statusText: String = switch pane.agentStatus {
        case .waiting: "Waiting"
        case .working: "Working"
        case .error: "Error"
        case .idle: "Ready"
        }
        let devPort = MobileDisplayFormat.previewablePort(from: pane.listeningPorts)

        let cardFill: Color = isWaiting
            ? theme.warning.opacity(theme.isDark ? 0.13 : 0.09)
            : (theme.isDark ? theme.cardBackground : theme.elevatedSurface)
        let borderColor: Color = isWaiting
            ? theme.warning.opacity(0.45)
            : (isWorking || tab.desktopFocused
                ? theme.accent.opacity(theme.isDark ? 0.42 : 0.34)
                : theme.border.opacity(0.45))

        return VStack(alignment: .leading, spacing: 10) {
            Button {
                selectedPaneForNav = pane
            } label: {
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 13) {
                        ZStack {
                            RoundedRectangle(cornerRadius: 12, style: .continuous)
                                .fill(statusTint.opacity(theme.isDark ? 0.20 : 0.13))
                                .frame(width: 42, height: 42)
                            Image(systemName: isWaiting ? "bell.badge.fill" : "sparkles")
                                .font(.system(size: 17, weight: .semibold))
                                .foregroundStyle(statusTint)
                        }

                        VStack(alignment: .leading, spacing: 2.5) {
                            Text(MobileDisplayFormat.abbreviateHome(tab.title))
                                .font(.headline.weight(.semibold))
                                .foregroundStyle(theme.foreground)
                                .lineLimit(1)
                                .truncationMode(.middle)
                            HStack(spacing: 6) {
                                Text(agentLabel)
                                    .font(.caption.weight(.medium))
                                    .foregroundStyle(theme.mutedForeground)
                                    .lineLimit(1)
                                if let devPort {
                                    Text(":\(String(devPort))")
                                        .font(.system(.caption2, design: .monospaced).weight(.medium))
                                        .foregroundStyle(theme.success)
                                }
                            }
                        }

                        Spacer(minLength: 6)

                        HStack(spacing: 4.5) {
                            Circle()
                                .fill(statusTint)
                                .frame(width: 6, height: 6)
                            Text(statusText)
                                .font(.caption.weight(.semibold))
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(statusTint.opacity(theme.isDark ? 0.20 : 0.12), in: Capsule())
                        .foregroundStyle(statusTint)

                        Image(systemName: "chevron.right")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(theme.mutedForeground.opacity(0.45))
                    }

                    if let detail = pane.agentDetail?.trimmingCharacters(in: .whitespacesAndNewlines),
                       !detail.isEmpty {
                        Text(detail)
                            .font(.footnote)
                            .foregroundStyle(theme.foreground.opacity(0.84))
                            .lineLimit(2)
                            .multilineTextAlignment(.leading)
                            .padding(.leading, 55)
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if isWaiting {
                HStack(spacing: 8) {
                    Button("Allow Once") {
                        store.sendQuickApproval(for: pane, action: .approveOnce)
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)

                    Button("Always") {
                        store.sendQuickApproval(for: pane, action: .approveAlways)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)

                    Button("Deny", role: .destructive) {
                        store.sendQuickApproval(for: pane, action: .deny)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)

                    Spacer()
                }
            }
        }
        .padding(.horizontal, 15)
        .padding(.vertical, isCompactHeight ? 11 : 14)
        .background(cardFill, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .stroke(borderColor, lineWidth: isWaiting || isWorking ? 1.1 : 1)
        )
        .shadow(
            color: theme.isDark ? Color.clear : theme.shadowColor.opacity(0.42),
            radius: 7,
            y: 2
        )
    }

    private func desktopFocusHeroSection(tab: MobileTabItem, pane: MobilePaneItem) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            sectionHeader(title: "On Desktop", count: nil, accentColor: nil, prominent: true)

            Button {
                selectedPaneForNav = pane
            } label: {
                HStack(spacing: 13) {
                    ZStack {
                        RoundedRectangle(cornerRadius: 12, style: .continuous)
                            .fill(theme.accent.opacity(theme.isDark ? 0.20 : 0.13))
                            .frame(width: 42, height: 42)
                        Image(systemName: "macwindow")
                            .font(.system(size: 17, weight: .semibold))
                            .foregroundStyle(theme.accent)
                    }
                    VStack(alignment: .leading, spacing: 2.5) {
                        Text(MobileDisplayFormat.abbreviateHome(tab.title))
                            .font(.headline.weight(.semibold))
                            .foregroundStyle(theme.foreground)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        Text(workspaceSubtitle(for: tab, displayTitle: MobileDisplayFormat.abbreviateHome(tab.title)))
                            .font(.caption.weight(.medium))
                            .foregroundStyle(theme.mutedForeground)
                            .lineLimit(1)
                    }
                    Spacer()
                    Text("Open")
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(theme.onAccent)
                        .padding(.horizontal, 13)
                        .padding(.vertical, 7)
                        .background(theme.accent, in: Capsule())
                }
                .padding(.horizontal, 15)
                .padding(.vertical, 14)
                .background(
                    theme.isDark ? theme.cardBackground : theme.elevatedSurface,
                    in: RoundedRectangle(cornerRadius: 16, style: .continuous)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 16, style: .continuous)
                        .stroke(theme.accent.opacity(theme.isDark ? 0.38 : 0.30), lineWidth: 1)
                )
                .shadow(
                    color: theme.isDark ? Color.clear : theme.shadowColor.opacity(0.42),
                    radius: 7,
                    y: 2
                )
            }
            .buttonStyle(.plain)
        }
    }

    // MARK: - Workspaces Section (Floating Cards Matching Launch Screen Craft)

    private var workspacesSection: some View {
        let displayedTabs = store.filteredTabs

        return VStack(alignment: .leading, spacing: 11) {
            sectionHeader(title: "Workspaces", count: displayedTabs.count, accentColor: nil, prominent: true)

            if !store.availableTags.isEmpty {
                tagFilterBar
            }

            if displayedTabs.isEmpty {
                VStack(spacing: 8) {
                    Image(systemName: "rectangle.stack")
                        .font(.title2)
                        .foregroundStyle(theme.mutedForeground)
                    Text("No active workspaces reported by host.")
                        .font(.subheadline)
                        .foregroundStyle(theme.mutedForeground)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 30)
                .background(
                    theme.isDark ? theme.cardBackground : theme.elevatedSurface,
                    in: RoundedRectangle(cornerRadius: 16, style: .continuous)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 16, style: .continuous)
                        .stroke(theme.border.opacity(0.45), lineWidth: 1)
                )
                .shadow(
                    color: theme.isDark ? Color.clear : theme.shadowColor.opacity(0.40),
                    radius: 7,
                    y: 2
                )
            } else {
                VStack(spacing: isCompactHeight ? 8 : 10) {
                    ForEach(displayedTabs) { tab in
                        workspaceRow(for: tab)
                    }
                }
            }
        }
    }

    private var tagFilterBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 7) {
                tagPill(label: "All", active: store.selectedTag == nil) {
                    withAnimation(.easeInOut(duration: 0.16)) {
                        store.selectedTag = nil
                    }
                }
                ForEach(store.availableTags, id: \.self) { tag in
                    tagPill(label: tag, active: store.selectedTag == tag) {
                        withAnimation(.easeInOut(duration: 0.16)) {
                            store.selectedTag = tag
                        }
                    }
                }
            }
            .padding(.vertical, 1)
        }
    }

    private func tagPill(label: String, active: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(label)
                .font(.footnote.weight(active ? .semibold : .medium))
                .padding(.horizontal, 13)
                .padding(.vertical, 6)
                .background(
                    active
                        ? theme.accent
                        : (theme.isDark ? theme.cardBackground : theme.elevatedSurface.opacity(0.92)),
                    in: Capsule()
                )
                .overlay(
                    Capsule()
                        .stroke(
                            active ? Color.clear : theme.border.opacity(0.42),
                            lineWidth: 0.8
                        )
                )
                .foregroundStyle(active ? theme.onAccent : theme.mutedForeground)
        }
        .buttonStyle(.plain)
    }

    private func workspaceSubtitle(for tab: MobileTabItem, displayTitle: String) -> String {
        if let agentPane = tab.panes.first(where: { $0.agentStatus == .waiting })
            ?? tab.panes.first(where: { $0.agentStatus == .working })
            ?? tab.panes.first(where: { $0.agentName != nil }),
           let rawAgent = agentPane.agentName {
            let name = MobileDisplayFormat.agentDisplayName(rawAgent)
            let state: String = switch agentPane.agentStatus {
            case .waiting: "Waiting"
            case .working: "Working"
            case .error: "Error"
            case .idle: "Ready"
            }
            if tab.panes.count > 1 {
                return "\(name) · \(state) · \(tab.panes.count) panes"
            }
            return "\(name) · \(state)"
        }
        if tab.hibernated {
            return "Hibernated"
        }
        if tab.panes.count > 1 {
            var uniqueLeaves: [String] = []
            for pane in tab.panes {
                let leaf = MobileDisplayFormat.shortLeaf(pane.cwd ?? pane.title)
                if !leaf.isEmpty && !uniqueLeaves.contains(where: { $0.caseInsensitiveCompare(leaf) == .orderedSame }) {
                    uniqueLeaves.append(leaf)
                }
            }
            if uniqueLeaves.count == 1 && uniqueLeaves[0].caseInsensitiveCompare(displayTitle) == .orderedSame {
                return "\(tab.panes.count) terminals"
            }
            let preview = uniqueLeaves.prefix(3).joined(separator: ", ")
            return preview.isEmpty ? "\(tab.panes.count) terminals" : "\(tab.panes.count) panes · \(preview)"
        }
        if let single = tab.panes.first {
            let leaf = MobileDisplayFormat.shortLeaf(single.cwd ?? single.title)
            if !leaf.isEmpty && leaf.caseInsensitiveCompare(displayTitle) != .orderedSame {
                return leaf
            }
        }
        return tab.desktopFocused ? "Active on desktop" : "Terminal"
    }

    private func workspaceRow(for tab: MobileTabItem) -> some View {
        let displayTabTitle = MobileDisplayFormat.abbreviateHome(tab.title)
        let primary = store.primaryPane(for: tab)
        let hasAgent = tab.panes.contains(where: { $0.agentName != nil })
        let agentStatusDot: Color? = {
            if tab.panes.contains(where: { $0.agentStatus == .waiting }) { return theme.warning }
            if tab.panes.contains(where: { $0.agentStatus == .error }) { return theme.danger }
            if tab.panes.contains(where: { $0.agentStatus == .working }) { return theme.accent }
            return nil
        }()
        let iconTint: Color = agentStatusDot
            ?? (tab.desktopFocused ? theme.accent : theme.accent.opacity(theme.isDark ? 0.85 : 0.78))
        let iconFill: Color = (agentStatusDot != nil || tab.desktopFocused)
            ? iconTint.opacity(theme.isDark ? 0.20 : 0.13)
            : theme.accent.opacity(theme.isDark ? 0.12 : 0.08)
        let borderColor: Color = tab.desktopFocused
            ? theme.accent.opacity(theme.isDark ? 0.40 : 0.30)
            : theme.border.opacity(0.45)
        let hasMultiplePanes = tab.panes.count > 1
        let isExpanded = hasMultiplePanes && expandedTabIds.contains(tab.id)

        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 12) {
                Button {
                    if let primary {
                        selectedPaneForNav = primary
                    }
                } label: {
                    HStack(spacing: 13) {
                        ZStack {
                            RoundedRectangle(cornerRadius: 11, style: .continuous)
                                .fill(iconFill)
                                .frame(width: 38, height: 38)
                            Image(systemName: hasAgent ? "sparkles" : "terminal")
                                .font(.system(size: 15, weight: .semibold))
                                .foregroundStyle(iconTint)
                        }

                        VStack(alignment: .leading, spacing: 2.5) {
                            HStack(spacing: 6) {
                                Text(displayTabTitle)
                                    .font(.headline.weight(.semibold))
                                    .foregroundStyle(theme.foreground)
                                    .lineLimit(1)
                                    .truncationMode(.middle)

                                if let dot = agentStatusDot {
                                    Circle()
                                        .fill(dot)
                                        .frame(width: 6.5, height: 6.5)
                                }

                                if tab.hibernated {
                                    Image(systemName: "moon.zzz.fill")
                                        .font(.caption2)
                                        .foregroundStyle(theme.mutedForeground.opacity(0.8))
                                }
                            }

                            Text(workspaceSubtitle(for: tab, displayTitle: displayTabTitle))
                                .font(.caption.weight(.medium))
                                .foregroundStyle(theme.mutedForeground)
                                .lineLimit(1)
                                .truncationMode(.tail)
                        }

                        Spacer(minLength: 6)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)

                if hasMultiplePanes {
                    Button {
                        withAnimation(.easeInOut(duration: 0.18)) {
                            if isExpanded {
                                expandedTabIds.remove(tab.id)
                            } else {
                                expandedTabIds.insert(tab.id)
                            }
                        }
                    } label: {
                        HStack(spacing: 3.5) {
                            Image(systemName: "square.split.2x1")
                                .font(.system(size: 10.5, weight: .medium))
                            Text("\(tab.panes.count)")
                                .font(.caption.weight(.semibold).monospacedDigit())
                        }
                        .foregroundStyle(isExpanded ? theme.onAccent : theme.accent)
                        .padding(.horizontal, 9.5)
                        .padding(.vertical, 5)
                        .background(
                            isExpanded
                                ? theme.accent
                                : theme.accent.opacity(theme.isDark ? 0.18 : 0.11),
                            in: Capsule()
                        )
                        .contentShape(Capsule())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(isExpanded ? "Collapse Panes" : "Show \(tab.panes.count) Panes")
                }

                Button {
                    if let primary {
                        selectedPaneForNav = primary
                    }
                } label: {
                    Image(systemName: "chevron.right")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(theme.mutedForeground.opacity(0.45))
                        .frame(width: 14, height: 28)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }

            if isExpanded {
                let disambiguatedLabels = paneDisplayLabels(for: tab.panes)
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 7) {
                        ForEach(Array(tab.panes.enumerated()), id: \.element.id) { idx, pane in
                            paneChip(for: pane, label: disambiguatedLabels[idx])
                        }
                    }
                    .padding(.leading, 51)
                }
                .transition(.opacity.combined(with: .move(edge: .top)))
            }
        }
        .padding(.horizontal, 15)
        .padding(.vertical, isCompactHeight ? 10 : 13)
        .background(
            theme.isDark ? theme.cardBackground : theme.elevatedSurface,
            in: RoundedRectangle(cornerRadius: 16, style: .continuous)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .stroke(borderColor, lineWidth: 1)
        )
        .shadow(
            color: theme.isDark ? Color.clear : theme.shadowColor.opacity(0.42),
            radius: 7,
            y: 2
        )
        .contextMenu {
            if hasMultiplePanes {
                let labels = paneDisplayLabels(for: tab.panes)
                ForEach(Array(tab.panes.enumerated()), id: \.element.id) { idx, pane in
                    Button {
                        selectedPaneForNav = pane
                    } label: {
                        Label(
                            labels[idx],
                            systemImage: pane.agentName != nil ? "sparkles" : "terminal"
                        )
                    }
                }
                Divider()
            }
            Button {
                Task { await store.handoffFocusOnDesktop(tabId: tab.id) }
            } label: {
                Label("Focus This Tab on Desktop", systemImage: "macwindow")
            }
        }
    }

    private func paneDisplayLabels(for panes: [MobilePaneItem]) -> [String] {
        let baseLabels: [String] = panes.map { pane in
            if let agent = pane.agentName {
                return MobileDisplayFormat.agentDisplayName(agent)
            }
            let base = pane.cwd ?? pane.title
            return MobileDisplayFormat.shortLeaf(base)
        }
        var counts: [String: Int] = [:]
        for label in baseLabels {
            counts[label, default: 0] += 1
        }
        var seen: [String: Int] = [:]
        return baseLabels.map { label in
            guard (counts[label] ?? 0) > 1 else { return label }
            let next = (seen[label] ?? 0) + 1
            seen[label] = next
            return "\(label) #\(next)"
        }
    }

    private func paneChip(for pane: MobilePaneItem, label: String) -> some View {
        let isAgent = pane.agentName != nil
        let devPort = MobileDisplayFormat.previewablePort(from: pane.listeningPorts)
        let activeStatusColor: Color? = switch pane.agentStatus {
        case .waiting: theme.warning
        case .working: theme.accent
        case .error: theme.danger
        case .idle: nil
        }

        return Button {
            selectedPaneForNav = pane
        } label: {
            HStack(spacing: 5.5) {
                if let dotColor = activeStatusColor {
                    Circle()
                        .fill(dotColor)
                        .frame(width: 6, height: 6)
                } else {
                    Image(systemName: isAgent ? "sparkles" : "terminal")
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(isAgent ? theme.accent : theme.mutedForeground)
                }

                Text(label)
                    .font(.footnote.weight(isAgent ? .semibold : .medium))
                    .foregroundStyle(isAgent ? theme.accent : theme.foreground.opacity(0.88))
                    .lineLimit(1)

                if let devPort {
                    Text(":\(String(devPort))")
                        .font(.system(.caption2, design: .monospaced))
                        .foregroundStyle(theme.success)
                }
            }
            .padding(.horizontal, 11)
            .padding(.vertical, 7)
            .background(
                isAgent
                    ? theme.accent.opacity(theme.isDark ? 0.18 : 0.12)
                    : theme.subtleSurface.opacity(theme.isDark ? 0.80 : 0.72),
                in: RoundedRectangle(cornerRadius: 9, style: .continuous)
            )
            .contentShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
        }
        .buttonStyle(.plain)
    }

    private func sectionHeader(
        title: String,
        count: Int?,
        accentColor: Color?,
        prominent: Bool = false
    ) -> some View {
        Group {
            if prominent {
                HStack(alignment: .firstTextBaseline, spacing: 7) {
                    Text(title)
                        .font(isCompactHeight ? .headline.weight(.bold) : .title3.weight(.bold))
                        .foregroundStyle(accentColor ?? theme.foreground)
                    if let count {
                        Text("\(count)")
                            .font(.subheadline.weight(.medium).monospacedDigit())
                            .foregroundStyle((accentColor ?? theme.mutedForeground).opacity(0.75))
                    }
                    Spacer()
                }
                .padding(.horizontal, 2)
            } else {
                HStack(spacing: 6) {
                    Text(title)
                        .font(.caption.weight(.semibold))
                        .tracking(0.6)
                        .foregroundStyle(accentColor ?? theme.mutedForeground)
                    Spacer()
                    if let count {
                        Text("\(count)")
                            .font(.caption.weight(.medium).monospacedDigit())
                            .foregroundStyle(theme.mutedForeground)
                    }
                }
                .padding(.horizontal, 4)
            }
        }
    }
}
