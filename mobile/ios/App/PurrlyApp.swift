import SwiftUI

/// The core, which the whole app shares.
let client: Client = {
    let folder = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
    let cache = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
    return Client(
        folder: folder.appending(path: "Purrly").path,
        cache: cache.appending(path: "Purrly").path, keeper: Keychain(),
        options: Preferences.saved().options)
}()

@main
struct PurrlyApp: App {
    @StateObject private var tabs = Tabs()
    @Environment(\.scenePhase) private var phase
    /// The system may end connections while the app is in the background.
    @State private var wasAway = false
    @State private var extraTime = ExtraTime()
    /// Made here, so that it is known before a stream is opened.
    private let cellular = Cellular.shared

    var body: some Scene {
        WindowGroup {
            // Only the composer makes room for the keyboard, see `Keyboard`. Turning
            // that off and on while the emote panel takes its place moved the views.
            // Without the reader, the system still makes room for it too.
            GeometryReader { _ in TabsView(tabs: tabs) }
                .ignoresSafeArea(.keyboard)
                .task { await prepareKeyboard() }
        }
        .onChange(of: phase) {
            if phase == .background {
                wasAway = true
                extraTime.begin()
            }
            if phase == .active, wasAway {
                wasAway = false
                extraTime.end()
                client.cameToForeground()
            }
        }
    }

    /// Has the system make what it needs for the keyboard. Otherwise it does so
    /// when the first menu is opened, which then takes noticeably longer.
    private func prepareKeyboard() async {
        try? await Task.sleep(for: .seconds(1))
        let scene = UIApplication.shared.connectedScenes.first as? UIWindowScene
        _ = scene?.keyWindow?.rootViewController?.view.keyboardLayoutGuide.layoutFrame
    }
}

/// Keeps the app running for a while after the user left it, about half a minute,
/// so that the chat stays connected when they are soon back.
@MainActor
private final class ExtraTime {
    private var task = UIBackgroundTaskIdentifier.invalid

    func begin() {
        guard task == .invalid else { return }
        task = UIApplication.shared.beginBackgroundTask(withName: "Chat") { [weak self] in
            // The system ends the app if this is not done at once.
            MainActor.assumeIsolated { self?.end() }
        }
    }

    func end() {
        guard task != .invalid else { return }
        UIApplication.shared.endBackgroundTask(task)
        task = .invalid
    }
}
