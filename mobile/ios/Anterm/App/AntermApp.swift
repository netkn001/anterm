import SwiftUI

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
            .onChange(of: scenePhase) { _, newPhase in
                switch newPhase {
                case .background:
                    store.handleEnterBackground()
                case .active:
                    Task { await store.handleReturnToForeground() }
                case .inactive:
                    break
                @unknown default:
                    break
                }
            }
        }
    }
}
