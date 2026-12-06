import SwiftUI

struct WorkbenchView: View {
    @EnvironmentObject private var store: MobileWorkbenchStore
    @State private var selectedPaneForNav: MobilePaneItem?
    @State private var hostBeingRenamed: FfiPairedHost?
    @State private var renameDraft: String = ""

    private var theme: MobileTheme {
        store.theme
    }

    var body: some View {
        ZStack(alignment: .bottom) {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    connectionHeader

                    if let err = store.errorBanner {
                        HStack(spacing: 8) {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .foregroundStyle(theme.warning)
                            Text(err)
                                .font(.footnote)
                            Spacer()
                            Button("Dismiss") { store.errorBanner = nil }
                                .font(.caption)
                        }
                        .padding(12)
                        .background(
                            theme.warning.opacity(theme.isDark ? 0.14 : 0.12),
                            in: RoundedRectangle(cornerRadius: 12)
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 12)
                                .stroke(theme.warning.opacity(0.32), lineWidth: 1)
                        )
                    }

                    if store.activeHost == nil {
                        pairedHostsSection
                    } else {
                        if !store.routes.isEmpty {
                            routesBar
                        }

                        if !store.waitingPanes.isEmpty {
                            waitingQueueSection
                        }

                        if !store.availableTags.isEmpty {
                            tagFilterBar
                        }

                        hybridTabsSection
                    }
                }
                .padding(.horizontal, 16)
                .padding(.top, 12)
                .padding(.bottom, 76)
            }
            .refreshable {
                await store.refreshWorkspace()
            }

            if let focusedPane = store.desktopFocusedPane, store.activeHost != nil {
                handoffCapsule(pane: focusedPane)
                    .padding(.bottom, 12)
            }
        }
        .foregroundStyle(theme.foreground)
        .background(theme.canvasBackground.ignoresSafeArea())
        .toolbarColorScheme(theme.colorScheme, for: .navigationBar)
        .navigationTitle("Anterm")
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                if store.activeHost != nil {
                    Button {
                        Task { await store.refreshWorkspace() }
                    } label: {
                        Image(systemName: "arrow.clockwise")
                    }
                    .disabled(store.isRefreshingWorkspace)
                }
                Button {
                    store.showPairingSheet = true
                } label: {
                    Image(systemName: "qrcode.viewfinder")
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

    private func handoffCapsule(pane: MobilePaneItem) -> some View {
        Button {
            selectedPaneForNav = pane
        } label: {
            HStack(spacing: 8) {
                Image(systemName: "arrow.triangle.2.circlepath")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(theme.accent)
                Text("Follow Desktop: \(pane.title)")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(theme.foreground)
                    .lineLimit(1)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 9)
            .background(theme.elevatedSurface.opacity(0.95), in: Capsule())
            .overlay(Capsule().stroke(theme.accent.opacity(0.5), lineWidth: 1))
            .shadow(color: theme.shadowColor, radius: 10, y: 4)
        }
        .buttonStyle(.plain)
    }

    private var connectionHeader: some View {
        HStack(spacing: 10) {
            Circle()
                .fill(
                    store.activeHost == nil
                        ? theme.mutedForeground
                        : (store.isConnected ? theme.success : (store.isReconnecting ? theme.warning : theme.danger))
                )
                .frame(width: 8, height: 8)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(store.activeHost?.hostName ?? "No Host Connected")
                        .font(.subheadline.weight(.semibold))
                    if let active = store.activeHost {
                        Button {
                            renameDraft = active.hostName
                            hostBeingRenamed = active
                        } label: {
                            Image(systemName: "pencil")
                                .font(.caption)
                                .foregroundStyle(theme.mutedForeground)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("Rename Host")
                    }
                }
                Text(store.connectionStatus)
                    .font(.caption)
                    .foregroundStyle(theme.mutedForeground)
            }
            Spacer()
            if store.activeHost != nil {
                if store.isReconnecting {
                    ProgressView()
                        .controlSize(.small)
                } else if !store.isConnected {
                    Button("Reconnect") {
                        Task { await store.reconnectActiveHost(reason: "Reconnecting...") }
                    }
                    .font(.caption.weight(.semibold))
                    .buttonStyle(.borderedProminent)
                }
                Button("Disconnect") {
                    store.disconnect()
                }
                .font(.caption.weight(.medium))
                .buttonStyle(.bordered)
            }
        }
        .padding(12)
        .background(theme.cardBackground, in: RoundedRectangle(cornerRadius: 12))
        .overlay(
            RoundedRectangle(cornerRadius: 12)
                .stroke(theme.border.opacity(0.5), lineWidth: 1)
        )
    }

    private var routesBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                Label(store.activeHost?.hostName ?? "Local", systemImage: "desktopcomputer")
                    .font(.caption.weight(.semibold))
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(theme.accent.opacity(theme.isDark ? 0.2 : 0.14), in: Capsule())
                    .foregroundStyle(theme.accent)

                ForEach(store.routes, id: \.key) { route in
                    HStack(spacing: 5) {
                        Circle()
                            .fill(route.connected ? theme.success : theme.mutedForeground)
                            .frame(width: 6, height: 6)
                        Text(route.hostLabel)
                            .font(.caption)
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(theme.subtleSurface, in: Capsule())
                    .overlay(Capsule().stroke(theme.border.opacity(0.45), lineWidth: 1))
                }
            }
        }
    }

    private var pairedHostsSection: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Paired Hosts")
                .font(.headline)

            if store.pairedHosts.isEmpty {
                VStack(spacing: 12) {
                    Image(systemName: "desktopcomputer")
                        .font(.largeTitle)
                        .foregroundStyle(theme.mutedForeground)
                    Text("Pair with Anterm Desktop (Settings → Mobile) or `anterm-server pair`")
                        .font(.subheadline)
                        .foregroundStyle(theme.mutedForeground)
                        .multilineTextAlignment(.center)
                    Button {
                        store.showPairingSheet = true
                    } label: {
                        Label("Pair New Host", systemImage: "qrcode.viewfinder")
                    }
                    .buttonStyle(.borderedProminent)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 32)
                .background(theme.cardBackground, in: RoundedRectangle(cornerRadius: 14))
                .overlay(
                    RoundedRectangle(cornerRadius: 14)
                        .stroke(theme.border.opacity(0.45), lineWidth: 1)
                )
            } else {
                ForEach(store.pairedHosts, id: \.hostNodeId) { host in
                    HStack(spacing: 10) {
                        VStack(alignment: .leading, spacing: 4) {
                            Text(host.hostName)
                                .font(.body.weight(.semibold))
                            Text(String(host.hostNodeId.prefix(16)) + "...")
                                .font(.system(.caption, design: .monospaced))
                                .foregroundStyle(theme.mutedForeground)
                        }
                        Spacer()
                        Button {
                            renameDraft = host.hostName
                            hostBeingRenamed = host
                        } label: {
                            Image(systemName: "pencil")
                                .font(.subheadline)
                                .foregroundStyle(theme.mutedForeground)
                                .padding(6)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("Rename \(host.hostName)")

                        Button(store.isConnecting ? "Connecting..." : "Connect") {
                            Task { await store.connect(host: host) }
                        }
                        .buttonStyle(.borderedProminent)
                        .disabled(store.isConnecting)
                    }
                    .padding(14)
                    .background(theme.cardBackground, in: RoundedRectangle(cornerRadius: 12))
                    .overlay(
                        RoundedRectangle(cornerRadius: 12)
                            .stroke(theme.border.opacity(0.45), lineWidth: 1)
                    )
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
            }
        }
    }

    /// Top-pinned Approval Queue for every waiting coding agent across all tabs.
    private var waitingQueueSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            Label("Needs Attention (\(store.waitingPanes.count))", systemImage: "bell.badge.fill")
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(theme.warning)

            ForEach(store.waitingPanes) { pane in
                VStack(alignment: .leading, spacing: 10) {
                    HStack {
                        Text(pane.agentName?.capitalized ?? "Agent")
                            .font(.caption.weight(.bold))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(theme.warning.opacity(0.2), in: Capsule())
                            .foregroundStyle(theme.warning)
                        Text(pane.title)
                            .font(.subheadline.weight(.medium))
                        Spacer()
                        Button("Inspect") {
                            selectedPaneForNav = pane
                        }
                        .font(.caption)
                    }
                    if let detail = pane.agentDetail {
                        Text(detail)
                            .font(.footnote)
                            .foregroundStyle(theme.mutedForeground)
                            .lineLimit(2)
                    }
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
                    }
                }
                .padding(12)
                .background(
                    theme.warning.opacity(theme.isDark ? 0.10 : 0.08),
                    in: RoundedRectangle(cornerRadius: 12)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 12)
                        .stroke(theme.warning.opacity(0.35), lineWidth: 1)
                )
            }
        }
    }

    private var tagFilterBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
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
                .font(.caption.weight(.medium))
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(active ? theme.accent : theme.subtleSurface, in: Capsule())
                .foregroundStyle(active ? theme.onAccent : theme.foreground)
                .overlay(
                    Capsule()
                        .stroke(active ? Color.clear : theme.border.opacity(0.45), lineWidth: 1)
                )
        }
    }

    /// Hybrid Multi-Pane Tab Cards: one master card per desktop Tab with live
    /// sub-rows for active/waiting split panes. Independent of PC active focus.
    private var hybridTabsSection: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("Tabs")
                    .font(.headline)
                Spacer()
                Text("\(store.filteredTabs.count)")
                    .font(.caption)
                    .foregroundStyle(theme.mutedForeground)
            }

            if store.filteredTabs.isEmpty {
                VStack(spacing: 8) {
                    Image(systemName: "rectangle.stack")
                        .font(.title2)
                        .foregroundStyle(theme.mutedForeground)
                    Text("No active tabs reported by host.")
                        .font(.subheadline)
                        .foregroundStyle(theme.mutedForeground)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 28)
                .background(theme.cardBackground, in: RoundedRectangle(cornerRadius: 12))
                .overlay(
                    RoundedRectangle(cornerRadius: 12)
                        .stroke(theme.border.opacity(0.45), lineWidth: 1)
                )
            } else {
                ForEach(store.filteredTabs) { tab in
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            Text(tab.title)
                                .font(.subheadline.weight(.semibold))
                            if tab.panes.count > 1 {
                                Text("⊞ \(tab.panes.count)")
                                    .font(.caption2.weight(.medium))
                                    .foregroundStyle(theme.mutedForeground)
                            }
                            if tab.desktopFocused {
                                Text("Desktop Active")
                                    .font(.caption2.weight(.medium))
                                    .padding(.horizontal, 7)
                                    .padding(.vertical, 2)
                                    .background(
                                        theme.accent.opacity(theme.isDark ? 0.2 : 0.14),
                                        in: Capsule()
                                    )
                                    .foregroundStyle(theme.accent)
                            }
                            if tab.hibernated {
                                Text("Sleeping")
                                    .font(.caption2)
                                    .foregroundStyle(theme.mutedForeground)
                            }
                            Spacer()
                            if let tag = tab.tag {
                                Text(tag)
                                    .font(.caption2)
                                    .foregroundStyle(theme.mutedForeground)
                            }
                        }

                        ForEach(tab.panes) { pane in
                            Button {
                                selectedPaneForNav = pane
                            } label: {
                                HStack(spacing: 10) {
                                    statusDot(for: pane.agentStatus)
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(pane.title)
                                            .font(.subheadline)
                                            .foregroundStyle(theme.foreground)
                                        if let cwd = pane.cwd {
                                            Text(cwd)
                                                .font(.system(.caption2, design: .monospaced))
                                                .foregroundStyle(theme.mutedForeground)
                                                .lineLimit(1)
                                        }
                                    }
                                    Spacer()
                                    if !pane.listeningPorts.isEmpty {
                                        Text(":\(pane.listeningPorts[0])")
                                            .font(.system(.caption2, design: .monospaced))
                                            .padding(.horizontal, 6)
                                            .padding(.vertical, 2)
                                            .background(
                                                theme.success.opacity(theme.isDark ? 0.16 : 0.12),
                                                in: Capsule()
                                            )
                                            .foregroundStyle(theme.success)
                                    }
                                    if let agent = pane.agentName {
                                        Text(agent)
                                            .font(.caption2.weight(.medium))
                                            .padding(.horizontal, 6)
                                            .padding(.vertical, 2)
                                            .background(theme.subtleSurface, in: Capsule())
                                            .foregroundStyle(theme.foreground)
                                    }
                                    Image(systemName: "chevron.right")
                                        .font(.caption2)
                                        .foregroundStyle(theme.mutedForeground.opacity(0.7))
                                }
                                .padding(10)
                                .background(
                                    theme.nestedCardBackground,
                                    in: RoundedRectangle(cornerRadius: 10)
                                )
                                .overlay(
                                    RoundedRectangle(cornerRadius: 10)
                                        .stroke(theme.border.opacity(0.4), lineWidth: 1)
                                )
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    .padding(14)
                    .background(theme.cardBackground, in: RoundedRectangle(cornerRadius: 14))
                    .overlay(
                        RoundedRectangle(cornerRadius: 14)
                            .stroke(theme.border.opacity(0.45), lineWidth: 1)
                    )
                    .contextMenu {
                        Button {
                            Task { await store.handoffFocusOnDesktop(tabId: tab.id) }
                        } label: {
                            Label("Focus This Tab on Desktop", systemImage: "macwindow")
                        }
                    }
                }
            }
        }
    }

    private func statusDot(for status: FfiAgentStatus) -> some View {
        let color: Color = switch status {
        case .working: theme.info
        case .waiting: theme.warning
        case .error: theme.danger
        case .idle: theme.success.opacity(0.85)
        }
        return Circle().fill(color).frame(width: 8, height: 8)
    }
}
