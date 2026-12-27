import SwiftUI

/// The core, which the whole app shares.
let client: Client = {
    let folder = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
    return Client(
        folder: folder.appending(path: "Purrly").path, keeper: Keychain(),
        options: Preferences.saved().options)
}()

@main
struct PurrlyApp: App {
    @StateObject private var tabs = Tabs()
    @Environment(\.scenePhase) private var phase
    /// The system may end connections while the app is in the background.
    @State private var wasAway = false

    var body: some Scene {
        WindowGroup {
            TabsView(tabs: tabs)
        }
        .onChange(of: phase) {
            if phase == .background { wasAway = true }
            if phase == .active, wasAway {
                wasAway = false
                client.cameToForeground()
            }
        }
    }
}
