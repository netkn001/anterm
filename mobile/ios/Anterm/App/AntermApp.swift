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
            .preferredColorScheme(.dark)
            .tint(Color(red: 0.36, green: 0.68, blue: 1.0))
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
