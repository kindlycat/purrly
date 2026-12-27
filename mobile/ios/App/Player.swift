import SwiftUI
import WebKit

/// The stream of a channel, in Twitch's own player. It takes a lot of memory,
/// all of which is freed once this is no longer shown.
struct PlayerView: View {
    let channel: String
    /// Whether it takes all the room there is, or as much as its width needs.
    let fills: Bool
    @ObservedObject private var account = PlayerAccount.shared
    @State private var failed = false
    @State private var attempt = 0

    var body: some View {
        WebPlayer(channel: channel, fills: fills, failed: $failed)
            .id([attempt, account.changes])
            .overlay {
                if failed {
                    VStack {
                        Text("The stream could not be loaded").foregroundStyle(.white)
                        Button("Retry") {
                            failed = false
                            attempt += 1
                        }
                        .buttonStyle(.bordered)
                        .tint(.white)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(.black)
                }
            }
    }
}

private struct WebPlayer: UIViewRepresentable {
    let channel: String
    let fills: Bool
    @Binding var failed: Bool

    func makeCoordinator() -> Coordinator { Coordinator(channel) }

    func makeUIView(context: Context) -> WKWebView {
        context.coordinator.failed = { failed = true }
        return context.coordinator.web
    }

    func updateUIView(_ web: WKWebView, context: Context) { context.coordinator.show(channel) }

    static func dismantleUIView(_ web: WKWebView, coordinator: Coordinator) { coordinator.close() }

    func sizeThatFits(_ size: ProposedViewSize, uiView: WKWebView, context: Context) -> CGSize? {
        guard !fills, let width = size.width, width.isFinite else { return nil }
        return CGSize(width: width, height: (width * 9 / 16).rounded())
    }

    @MainActor
    final class Coordinator: NSObject, WKScriptMessageHandler, WKNavigationDelegate, WKUIDelegate {
        let web: WKWebView
        var failed: () -> Void = {}
        private var channel: String
        private var playing = false
        /// Whether to go on playing when the app is back.
        private var resumes = false

        init(_ channel: String) {
            self.channel = channel
            let configuration = WKWebViewConfiguration()
            configuration.allowsInlineMediaPlayback = true
            configuration.mediaTypesRequiringUserActionForPlayback = []
            configuration.preferences.isElementFullscreenEnabled = true
            web = WKWebView(frame: .zero, configuration: configuration)
            super.init()
            configuration.userContentController.add(self, name: "player")
            configuration.userContentController.addUserScript(WKUserScript(source: """
                for (const event of ["playing", "pause", "ended", "emptied"])
                    document.addEventListener(event, () => webkit.messageHandlers.player.postMessage(event), true)
                """, injectionTime: .atDocumentStart, forMainFrameOnly: true))
            configuration.userContentController.addUserScript(
                WKUserScript(source: lowDelay, injectionTime: .atDocumentStart, forMainFrameOnly: true))
            web.navigationDelegate = self
            web.uiDelegate = self
            web.isOpaque = false
            web.backgroundColor = .black
            web.scrollView.isScrollEnabled = false
            web.scrollView.contentInsetAdjustmentBehavior = .never
            let center = NotificationCenter.default
            center.addObserver(self, selector: #selector(leaving), name: UIApplication.willResignActiveNotification, object: nil)
            center.addObserver(self, selector: #selector(cameBack), name: UIApplication.didBecomeActiveNotification, object: nil)
            load()
        }

        func show(_ channel: String) {
            guard channel != self.channel else { return }
            self.channel = channel
            load()
        }

        func close() {
            NotificationCenter.default.removeObserver(self)
            // It keeps this object, which keeps the view.
            web.configuration.userContentController.removeAllScriptMessageHandlers()
            web.stopLoading()
            web.loadHTMLString("", baseURL: nil)
        }

        private static let host = "player.twitch.tv"

        /// The player is opened as a page of its own: in a frame of another
        /// page, the system would keep the user's Twitch login from it.
        private func load() {
            playing = false
            var address = URLComponents()
            (address.scheme, address.host, address.path) = ("https", Self.host, "/")
            address.queryItems = [
                URLQueryItem(name: "channel", value: channel),
                URLQueryItem(name: "muted", value: "false"),
                URLQueryItem(name: "parent", value: "localhost"),
            ]
            if let url = address.url { web.load(URLRequest(url: url)) }
        }

        @objc private func leaving() { resumes = playing }

        /// The system pauses the stream while the app is in the background.
        @objc private func cameBack() {
            if resumes { web.evaluateJavaScript("document.querySelector('video')?.play(); null") }
            resumes = false
        }

        func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
            playing = message.body as? String == "playing"
        }

        func webView(_ web: WKWebView, didFail navigation: WKNavigation!, withError error: Error) { ended(error) }

        func webView(
            _ web: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error
        ) { ended(error) }

        private func ended(_ error: Error) {
            // Not when another page is loaded instead.
            if (error as? URLError)?.code != .cancelled { failed() }
        }

        /// The system may end the player when memory is short.
        func webViewWebContentProcessDidTerminate(_ web: WKWebView) { load() }

        /// Links in the player open outside of the app.
        func webView(
            _ web: WKWebView, decidePolicyFor action: WKNavigationAction
        ) async -> WKNavigationActionPolicy {
            guard let frame = action.targetFrame, frame.isMainFrame, let url = action.request.url else { return .allow }
            if url.host() == Self.host || url.scheme == "about" { return .allow }
            open(url)
            return .cancel
        }

        func webView(
            _ web: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
            for action: WKNavigationAction, windowFeatures: WKWindowFeatures
        ) -> WKWebView? {
            if let url = action.request.url { open(url) }
            return nil
        }

        private func open(_ url: URL) {
            if url.scheme == "https" { UIApplication.shared.open(url) }
        }
    }
}

/// Brings Twitch's player closer to what is live, from about 16 seconds to 4.
///
/// On phones it leaves the video to the system, which stays far behind: it can
/// only load video itself with `MediaSource`, which iPhones have under another
/// name, and only for videos that cannot be sent to a TV. The player then loads
/// the newest video, but keeps the distance it started with, so the video is
/// moved forward to near the end of what is loaded.
///
/// Some streams do not play this way. Those are left to the system.
private let lowDelay = """
    const unplayable = "unplayable" + location.search
    if (window.ManagedMediaSource && !window.MediaSource && !sessionStorage.getItem(unplayable)) {
        window.MediaSource = ManagedMediaSource
        window.SourceBuffer ??= window.ManagedSourceBuffer
        const create = document.createElement
        document.createElement = function (name, ...rest) {
            const element = create.call(this, name, ...rest)
            if (element instanceof HTMLVideoElement) element.disableRemotePlayback = true
            return element
        }
        // Twitch's player tries again by itself, but not for long.
        let errors = 0
        document.addEventListener("error", event => {
            if (!(event.target instanceof HTMLVideoElement) || ++errors < 2) return
            sessionStorage.setItem(unplayable, "yes")
            location.reload()
        }, true)
        // The seconds to keep in reserve. More after each interruption.
        let reserve = 2, moved = 0
        document.addEventListener("waiting", () => {
            if (Date.now() - moved > 3000) reserve = Math.min(reserve + 1, 8)
        }, true)
        setInterval(() => {
            const video = document.querySelector("video")
            if (!video || video.paused || video.seeking || !video.buffered.length) return
            // Ads are shown in full.
            if (document.querySelector('[data-a-target^="video-ad"]')) return
            const end = video.buffered.end(video.buffered.length - 1)
            if (end - video.currentTime < reserve + 2 || Date.now() - moved < 5000) return
            moved = Date.now()
            video.currentTime = end - reserve
        }, 1000)
    }
    """

/// The user's login on Twitch's website, which the player uses. It has nothing
/// to do with the account that the chat uses, and stays in the web view.
@MainActor
final class PlayerAccount: NSObject, ObservableObject, WKHTTPCookieStoreObserver {
    static let shared = PlayerAccount()
    @Published private(set) var signedIn = false
    /// Counts sign-ins and sign-outs, after which the player has to load again.
    @Published private(set) var changes = 0
    @Published var signingIn = false
    private let store = WKWebsiteDataStore.default()

    private override init() {
        super.init()
        store.httpCookieStore.add(self)
        cookiesDidChange(in: store.httpCookieStore)
    }

    nonisolated func cookiesDidChange(in cookies: WKHTTPCookieStore) {
        Task { @MainActor in
            signedIn = await cookies.allCookies().contains {
                $0.name == "auth-token" && ($0.domain == "twitch.tv" || $0.domain.hasSuffix(".twitch.tv"))
            }
            if signedIn, signingIn {
                signingIn = false
                changes += 1
            }
        }
    }

    func signOut() {
        Task {
            let kinds = WKWebsiteDataStore.allWebsiteDataTypes()
            let records = await store.dataRecords(ofTypes: kinds).filter { $0.displayName == "twitch.tv" }
            await store.removeData(ofTypes: kinds, for: records)
            signedIn = false
            changes += 1
        }
    }
}

/// Twitch's own page to log in on.
struct PlayerSignIn: View {
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Page()
                .ignoresSafeArea(edges: .bottom)
                .navigationTitle("Sign in to the player")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                }
        }
    }

    private struct Page: UIViewRepresentable {
        func makeUIView(context: Context) -> WKWebView {
            let web = WKWebView()
            web.load(URLRequest(url: URL(string: "https://www.twitch.tv/login")!))
            return web
        }

        func updateUIView(_ web: WKWebView, context: Context) {}
    }
}
