import SwiftUI
import UIKit

@main
struct AntermApp: App {
    @StateObject private var store = MobileWorkbenchStore()
    @Environment(\.scenePhase) private var scenePhase

    var body: some Scene {
        WindowGroup {
            NavigationStack {
                WorkbenchView()
            }
            .environmentObject(store)
            .preferredColorScheme(store.theme.colorScheme)
            .tint(store.theme.accent)
            .onReceive(
                NotificationCenter.default.publisher(
                    for: UIApplication.willEnterForegroundNotification
                )
            ) { _ in
                // Start foreground resume as soon as iOS begins switching back,
                // overlapping QUIC handshake with the app-switcher animation.
                Task { await store.handleReturnToForeground(fromWillEnterForeground: true) }
            }
            .onChange(of: scenePhase) { _, newPhase in
                switch newPhase {
                case .background:
                    store.handleEnterBackground()
                case .active:
                    Task { await store.handleReturnToForeground(fromWillEnterForeground: false) }
                case .inactive:
                    break
                @unknown default:
                    break
                }
            }
        }
    }
}
