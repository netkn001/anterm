import SwiftUI

struct WorkbenchView: View {
    @EnvironmentObject private var store: MobileWorkbenchStore
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @State private var selectedPaneForNav: MobilePaneItem?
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
            VStack(alignment: .leading, spacing: isCompactHeight ? 12 : 18) {
                if let err = store.errorBanner {
                    errorBannerView(err)
                }

                if store.activeHost == nil {
                    pairedHostsLandingSection
                } else {
                    if !store.isConnected || store.isReconnecting {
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
            .padding(.top, isCompactHeight ? 6 : (store.activeHost == nil ? 16 : 10))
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
                Button {
                    store.showPairingSheet = true
                } label: {
                    Image(systemName: "qrcode.viewfinder")
                        .font(.subheadline.weight(.medium))
                }
                .accessibilityLabel("Pair Desktop")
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
                        Task { await store.reconnectActiveHost(reason: "Reconnecting...") }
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
                    Task { await store.reconnectActiveHost(reason: "Reconnecting...") }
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

                    Button {
                        store.showPairingSheet = true
                    } label: {
                        HStack(spacing: 8) {
                            Image(systemName: "qrcode.viewfinder")
                                .font(.subheadline.weight(.semibold))
                            Text("Pair Another Computer")
                                .font(.subheadline.weight(.semibold))
                        }
                        .foregroundStyle(theme.accent)
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 13)
                        .background(
                            theme.accent.opacity(theme.isDark ? 0.14 : 0.09),
                            in: RoundedRectangle(cornerRadius: 14, style: .continuous)
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 14, style: .continuous)
                                .stroke(theme.accent.opacity(0.28), lineWidth: 1)
                        )
                    }
                    .buttonStyle(.plain)
                    .padding(.top, 4)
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
        VStack(alignment: .leading, spacing: 8) {
            sectionHeader(
                title: store.waitingPanes.isEmpty ? "AGENTS" : "NEEDS ATTENTION",
                count: store.agentSessions.count,
                accentColor: store.waitingPanes.isEmpty ? nil : theme.warning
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

        let cardFill: Color = isWaiting
            ? theme.warning.opacity(theme.isDark ? 0.13 : 0.09)
            : (theme.isDark ? theme.cardBackground : theme.elevatedSurface)
        let borderColor: Color = isWaiting
            ? theme.warning.opacity(0.45)
            : (isWorking || tab.desktopFocused
                ? theme.accent.opacity(theme.isDark ? 0.42 : 0.32)
                : theme.border.opacity(0.4))

        return VStack(alignment: .leading, spacing: 10) {
            Button {
                selectedPaneForNav = pane
            } label: {
                VStack(alignment: .leading, spacing: 9) {
                    HStack(spacing: 10) {
                        ZStack {
                            RoundedRectangle(cornerRadius: 9, style: .continuous)
                                .fill(statusTint.opacity(theme.isDark ? 0.22 : 0.14))
                                .frame(width: 34, height: 34)
                            Image(systemName: isWaiting ? "bell.badge.fill" : "sparkles")
                                .font(.system(size: 14, weight: .semibold))
                                .foregroundStyle(statusTint)
                        }

                        VStack(alignment: .leading, spacing: 1.5) {
                            Text(MobileDisplayFormat.abbreviateHome(tab.title))
                                .font(.headline.weight(.semibold))
                                .foregroundStyle(theme.foreground)
                                .lineLimit(1)
                                .truncationMode(.middle)
                            Text(agentLabel)
                                .font(.caption.weight(.medium))
                                .foregroundStyle(theme.mutedForeground)
                                .lineLimit(1)
                        }

                        Spacer(minLength: 6)

                        HStack(spacing: 4) {
                            Circle()
                                .fill(statusTint)
                                .frame(width: 6, height: 6)
                            Text(statusText)
                                .font(.caption.weight(.semibold))
                        }
                        .padding(.horizontal, 9)
                        .padding(.vertical, 4)
                        .background(statusTint.opacity(theme.isDark ? 0.2 : 0.13), in: Capsule())
                        .foregroundStyle(statusTint)
                    }

                    if let detail = pane.agentDetail?.trimmingCharacters(in: .whitespacesAndNewlines),
                       !detail.isEmpty {
                        Text(detail)
                            .font(.footnote)
                            .foregroundStyle(theme.foreground.opacity(0.86))
                            .lineLimit(2)
                            .multilineTextAlignment(.leading)
                    }

                    HStack(spacing: 8) {
                        if let cwd = pane.cwd {
                            Text(MobileDisplayFormat.abbreviateHome(cwd))
                                .font(.system(.caption, design: .monospaced))
                                .foregroundStyle(theme.mutedForeground)
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                        Spacer(minLength: 6)
                        if let firstPort = pane.listeningPorts.first {
                            Text(":\(String(firstPort))")
                                .font(.system(.caption, design: .monospaced).weight(.medium))
                                .padding(.horizontal, 7)
                                .padding(.vertical, 2.5)
                                .background(
                                    theme.success.opacity(theme.isDark ? 0.18 : 0.12),
                                    in: Capsule()
                                )
                                .foregroundStyle(theme.success)
                        }
                        Image(systemName: "chevron.right")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(theme.mutedForeground.opacity(0.5))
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
        .padding(isCompactHeight ? 11 : 14)
        .background(cardFill, in: RoundedRectangle(cornerRadius: 15, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 15, style: .continuous)
                .stroke(borderColor, lineWidth: isWaiting || isWorking ? 1.2 : 1)
        )
        .shadow(
            color: theme.isDark ? Color.clear : theme.shadowColor.opacity(0.45),
            radius: 6,
            y: 2
        )
    }

    private func desktopFocusHeroSection(tab: MobileTabItem, pane: MobilePaneItem) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            sectionHeader(title: "ON DESKTOP", count: nil, accentColor: nil)

            Button {
                selectedPaneForNav = pane
            } label: {
                HStack(spacing: 12) {
                    ZStack {
                        RoundedRectangle(cornerRadius: 9, style: .continuous)
                            .fill(theme.accent.opacity(theme.isDark ? 0.2 : 0.13))
                            .frame(width: 34, height: 34)
                        Image(systemName: "macwindow")
                            .font(.system(size: 14, weight: .semibold))
                            .foregroundStyle(theme.accent)
                    }
                    VStack(alignment: .leading, spacing: 2) {
                        Text(MobileDisplayFormat.abbreviateHome(tab.title))
                            .font(.headline.weight(.semibold))
                            .foregroundStyle(theme.foreground)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        if let cwd = pane.cwd {
                            Text(MobileDisplayFormat.abbreviateHome(cwd))
                                .font(.system(.caption, design: .monospaced))
                                .foregroundStyle(theme.mutedForeground)
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                    }
                    Spacer()
                    Text("Open")
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(theme.accent)
                    Image(systemName: "chevron.right")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(theme.accent.opacity(0.75))
                }
                .padding(14)
                .background(
                    theme.isDark ? theme.cardBackground : theme.elevatedSurface,
                    in: RoundedRectangle(cornerRadius: 15, style: .continuous)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 15, style: .continuous)
                        .stroke(theme.accent.opacity(theme.isDark ? 0.4 : 0.3), lineWidth: 1)
                )
                .shadow(
                    color: theme.isDark ? Color.clear : theme.shadowColor.opacity(0.4),
                    radius: 6,
                    y: 2
                )
            }
            .buttonStyle(.plain)
        }
    }

    // MARK: - Workspaces Section (Matches PC Sidebar Tag Grouping, Untagged Last)

    private var workspacesSection: some View {
        let sections = store.workspaceSections
        let showGroupLabels = store.selectedTag == nil && !store.availableTags.isEmpty

        return VStack(alignment: .leading, spacing: 10) {
            sectionHeader(title: "WORKSPACES", count: store.filteredTabs.count, accentColor: nil)

            if !store.availableTags.isEmpty {
                tagFilterBar
            }

            if sections.isEmpty {
                VStack(spacing: 8) {
                    Image(systemName: "rectangle.stack")
                        .font(.title2)
                        .foregroundStyle(theme.mutedForeground)
                    Text("No active workspaces reported by host.")
                        .font(.subheadline)
                        .foregroundStyle(theme.mutedForeground)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 28)
                .background(
                    theme.isDark ? theme.cardBackground : theme.elevatedSurface,
                    in: RoundedRectangle(cornerRadius: 14, style: .continuous)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .stroke(theme.border.opacity(0.4), lineWidth: 1)
                )
            } else {
                VStack(alignment: .leading, spacing: 12) {
                    ForEach(sections) { section in
                        VStack(alignment: .leading, spacing: 6) {
                            if showGroupLabels {
                                HStack(spacing: 5) {
                                    if let tag = section.tag {
                                        Image(systemName: "tag.fill")
                                            .font(.system(size: 9))
                                            .foregroundStyle(theme.mutedForeground.opacity(0.8))
                                        Text(tag)
                                            .font(.caption.weight(.semibold))
                                            .foregroundStyle(theme.mutedForeground)
                                    } else {
                                        Text("Other")
                                            .font(.caption.weight(.semibold))
                                            .foregroundStyle(theme.mutedForeground.opacity(0.85))
                                    }
                                    Spacer()
                                }
                                .padding(.horizontal, 4)
                            }

                            VStack(spacing: 0) {
                                ForEach(Array(section.tabs.enumerated()), id: \.element.id) { index, tab in
                                    workspaceRow(for: tab, hideRedundantTag: showGroupLabels)
                                    if index < section.tabs.count - 1 {
                                        Rectangle()
                                            .fill(theme.divider.opacity(theme.isDark ? 0.8 : 0.65))
                                            .frame(height: 0.5)
                                            .padding(.leading, 14)
                                    }
                                }
                            }
                            .background(theme.isDark ? theme.cardBackground : theme.elevatedSurface)
                            .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                            .overlay(
                                RoundedRectangle(cornerRadius: 14, style: .continuous)
                                    .stroke(theme.border.opacity(0.42), lineWidth: 1)
                            )
                        }
                    }
                }
            }
        }
    }

    private var tagFilterBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 7) {
                tagPill(label: "All", active: store.selectedTag == nil) {
                    store.selectedTag = nil
                }
                ForEach(store.availableTags, id: \.self) { tag in
                    tagPill(label: tag, active: store.selectedTag == tag) {
                        store.selectedTag = tag
                    }
                }
            }
        }
    }

    private func tagPill(label: String, active: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(label)
                .font(.footnote.weight(active ? .semibold : .medium))
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(
                    active ? theme.accent : theme.subtleSurface.opacity(theme.isDark ? 0.8 : 0.78),
                    in: Capsule()
                )
                .foregroundStyle(active ? theme.onAccent : theme.mutedForeground)
        }
        .buttonStyle(.plain)
    }

    private func workspaceRow(for tab: MobileTabItem, hideRedundantTag: Bool) -> some View {
        let displayTabTitle = MobileDisplayFormat.abbreviateHome(tab.title)
        let primary = store.primaryPane(for: tab)
        let showTag: String? = hideRedundantTag
            ? nil
            : tab.tag.flatMap { tag in
                tag.caseInsensitiveCompare(displayTabTitle) == .orderedSame ? nil : tag
            }
        let showPaneChips = tab.panes.count > 1 || tab.panes.contains(where: { $0.agentName != nil })

        return VStack(alignment: .leading, spacing: 8) {
            Button {
                if let primary {
                    selectedPaneForNav = primary
                }
            } label: {
                HStack(spacing: 9) {
                    RoundedRectangle(cornerRadius: 1.5)
                        .fill(tab.desktopFocused ? theme.accent : Color.clear)
                        .frame(width: 3, height: 19)

                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 6) {
                            Text(displayTabTitle)
                                .font(.body.weight(.semibold))
                                .foregroundStyle(theme.foreground)
                                .lineLimit(1)
                                .truncationMode(.middle)

                            if tab.hibernated {
                                Image(systemName: "moon.zzz.fill")
                                    .font(.caption)
                                    .foregroundStyle(theme.mutedForeground)
                            }
                        }

                        if !showPaneChips,
                           let singleCwd = tab.panes.first?.cwd {
                            let abbr = MobileDisplayFormat.abbreviateHome(singleCwd)
                            if MobileDisplayFormat.normalizedComparablePath(abbr)
                                != MobileDisplayFormat.normalizedComparablePath(displayTabTitle) {
                                Text(abbr)
                                    .font(.system(.caption, design: .monospaced))
                                    .foregroundStyle(theme.mutedForeground)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                            }
                        }
                    }

                    Spacer(minLength: 6)

                    if let showTag {
                        Text(showTag)
                            .font(.caption.weight(.medium))
                            .foregroundStyle(theme.mutedForeground)
                            .padding(.horizontal, 7)
                            .padding(.vertical, 2)
                            .background(theme.subtleSurface.opacity(0.8), in: Capsule())
                    }

                    if tab.panes.count > 1 {
                        HStack(spacing: 3) {
                            Image(systemName: "square.split.2x1")
                                .font(.system(size: 10, weight: .medium))
                            Text("\(tab.panes.count)")
                                .font(.caption.weight(.medium).monospacedDigit())
                        }
                        .foregroundStyle(theme.mutedForeground.opacity(0.85))
                    }

                    Image(systemName: "chevron.right")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(theme.mutedForeground.opacity(0.45))
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if showPaneChips {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(tab.panes) { pane in
                            paneChip(for: pane)
                        }
                    }
                    .padding(.leading, 12)
                }
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, isCompactHeight ? 8 : 11)
        .contextMenu {
            Button {
                Task { await store.handoffFocusOnDesktop(tabId: tab.id) }
            } label: {
                Label("Focus This Tab on Desktop", systemImage: "macwindow")
            }
        }
    }

    private func paneChip(for pane: MobilePaneItem) -> some View {
        let isAgent = pane.agentName != nil
        let label: String = {
            if let agent = pane.agentName {
                return MobileDisplayFormat.agentDisplayName(agent)
            }
            let base = pane.cwd ?? pane.title
            return MobileDisplayFormat.shortLeaf(base)
        }()
        let activeStatusColor: Color? = switch pane.agentStatus {
        case .waiting: theme.warning
        case .working: theme.accent
        case .error: theme.danger
        case .idle: nil
        }

        return Button {
            selectedPaneForNav = pane
        } label: {
            HStack(spacing: 5) {
                if let dotColor = activeStatusColor {
                    Circle()
                        .fill(dotColor)
                        .frame(width: 6.5, height: 6.5)
                } else {
                    Image(systemName: isAgent ? "sparkles" : "terminal")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(isAgent ? theme.accent : theme.mutedForeground)
                }

                Text(label)
                    .font(.footnote.weight(isAgent ? .semibold : .medium))
                    .foregroundStyle(isAgent ? theme.accent : theme.foreground.opacity(0.88))
                    .lineLimit(1)

                if let firstPort = pane.listeningPorts.first {
                    Text(":\(String(firstPort))")
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(theme.success)
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(
                isAgent
                    ? theme.accent.opacity(theme.isDark ? 0.18 : 0.12)
                    : theme.subtleSurface.opacity(theme.isDark ? 0.82 : 0.76),
                in: RoundedRectangle(cornerRadius: 8, style: .continuous)
            )
        }
        .buttonStyle(.plain)
    }

    private func sectionHeader(title: String, count: Int?, accentColor: Color?) -> some View {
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
