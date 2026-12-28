import SwiftUI
import WebKit

/// What plays the streams.
enum PlayerKind: String, CaseIterable {
    /// Twitch's own, in a web view.
    case twitch
    /// The one of the system, see `NativePlayer`.
    case native

    /// Where the choice is kept.
    static let key = "player"
}

enum StreamProblem {
    case offline, failed
}

/// The stream of a channel. It takes a lot of memory, all of which is freed
/// once this is no longer shown.
struct PlayerView: View {
    let channel: String
    /// Whether it takes all the room there is, or as much as its width needs.
    let fills: Bool
    /// Whether nothing else is shown. Twitch's player has a full screen of its own.
    @Binding var fullScreen: Bool
    @AppStorage(PlayerKind.key) private var kind = PlayerKind.twitch
    @AppStorage(playerStyleKey) private var styled = false
    @AppStorage(NativePlayer.qualityKey) private var quality = NativePlayer.defaultQuality
    @ObservedObject private var account = PlayerAccount.shared
    @State private var problem: StreamProblem?
    @State private var attempt = 0
    @State private var muted = false
    /// Whether the user paused the stream. Another player then does not start it.
    @State private var paused = false

    var body: some View {
        Group {
            switch kind {
            case .twitch:
                WebPlayer(channel: channel, fills: fills, styled: styled, problem: $problem)
                    .id([attempt, account.changes, styled ? 1 : 0])
            case .native:
                NativePlayer(
                    channel: channel, fills: fills, quality: $quality, muted: $muted, paused: $paused,
                    fullScreen: $fullScreen, problem: $problem
                )
                .id([attempt, quality, account.changes])
            }
        }
        .overlay {
            if let problem {
                VStack {
                    Text(problem == .offline ? "The channel is offline" : "The stream could not be loaded")
                        .foregroundStyle(.white)
                    Button("Retry") {
                        self.problem = nil
                        paused = false
                        attempt += 1
                    }
                    .buttonStyle(.bordered)
                    .tint(.white)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(.black)
            }
        }
        // The message covers the button to leave it.
        .onChange(of: problem) { if problem != nil { fullScreen = false } }
        .onChange(of: channel) { problem = nil }
        .onChange(of: kind) { (problem, paused) = (nil, false) }
        .onChange(of: quality) { problem = nil }
        .onChange(of: account.changes) { problem = nil }
        // The other player stays as it is.
        .onChange(of: styled) { if kind == .twitch { problem = nil } }
    }
}

/// The size of a stream that is as wide as the screen.
func streamSize(_ size: ProposedViewSize, fills: Bool) -> CGSize? {
    guard !fills, let width = size.width, width.isFinite else { return nil }
    return CGSize(width: width, height: (width * 9 / 16).rounded())
}

private struct WebPlayer: UIViewRepresentable {
    let channel: String
    let fills: Bool
    let styled: Bool
    @Binding var problem: StreamProblem?

    func makeCoordinator() -> Coordinator { Coordinator(channel, styled: styled) }

    func makeUIView(context: Context) -> WKWebView {
        context.coordinator.failed = { problem = .failed }
        return context.coordinator.web
    }

    func updateUIView(_ web: WKWebView, context: Context) { context.coordinator.show(channel) }

    static func dismantleUIView(_ web: WKWebView, coordinator: Coordinator) { coordinator.close() }

    func sizeThatFits(_ size: ProposedViewSize, uiView: WKWebView, context: Context) -> CGSize? {
        streamSize(size, fills: fills)
    }

    @MainActor
    final class Coordinator: NSObject, WKScriptMessageHandler, WKNavigationDelegate, WKUIDelegate {
        let web: WKWebView
        var failed: () -> Void = {}
        private var channel: String
        private var playing = false
        /// Whether to go on playing when the app is back.
        private var resumes = false
        /// When the app went to the background.
        private var leftAt: Date?
        /// For picture in picture, which Twitch's player has no button for. Shown
        /// for a while after a tap, like the buttons of the player.
        private let pictureButton = UIButton(configuration: .gray())
        private var hiding: Task<Void, Never>?

        init(_ channel: String, styled: Bool) {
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
                document.addEventListener("touchend", () => webkit.messageHandlers.player.postMessage("tap"), true)
                """, injectionTime: .atDocumentStart, forMainFrameOnly: true))
            configuration.userContentController.addUserScript(
                WKUserScript(source: lowDelay, injectionTime: .atDocumentStart, forMainFrameOnly: true))
            if styled {
                configuration.userContentController.addUserScript(
                    WKUserScript(source: playerStyle, injectionTime: .atDocumentStart, forMainFrameOnly: true))
                pictureButton.configuration?.cornerStyle = .capsule
            }
            web.navigationDelegate = self
            web.uiDelegate = self
            web.isOpaque = false
            web.backgroundColor = .black
            web.scrollView.isScrollEnabled = false
            web.scrollView.contentInsetAdjustmentBehavior = .never
            addPictureButton()
            let center = NotificationCenter.default
            center.addObserver(self, selector: #selector(leaving), name: UIApplication.willResignActiveNotification, object: nil)
            center.addObserver(self, selector: #selector(left), name: UIApplication.didEnterBackgroundNotification, object: nil)
            center.addObserver(self, selector: #selector(cameBack), name: UIApplication.didBecomeActiveNotification, object: nil)
            load()
        }

        private func addPictureButton() {
            pictureButton.configuration?.image = UIImage(systemName: "pip.enter")
            pictureButton.configuration?.baseForegroundColor = .white
            pictureButton.configuration?.background.backgroundColor = .black.withAlphaComponent(0.5)
            pictureButton.accessibilityLabel = String(localized: "Picture in picture")
            pictureButton.addAction(UIAction { [weak self] _ in self?.togglePicture() }, for: .touchUpInside)
            pictureButton.translatesAutoresizingMaskIntoConstraints = false
            pictureButton.alpha = 0
            web.addSubview(pictureButton)
            NSLayoutConstraint.activate([
                pictureButton.topAnchor.constraint(equalTo: web.safeAreaLayoutGuide.topAnchor, constant: 8),
                pictureButton.trailingAnchor.constraint(equalTo: web.safeAreaLayoutGuide.trailingAnchor, constant: -8),
                pictureButton.widthAnchor.constraint(equalToConstant: 44),
                pictureButton.heightAnchor.constraint(equalToConstant: 44),
            ])
        }

        private func showPictureButton() {
            hiding?.cancel()
            UIView.animate(withDuration: 0.2) { self.pictureButton.alpha = 1 }
            guard !UIAccessibility.isVoiceOverRunning else { return }
            hiding = Task { [weak self] in
                do { try await Task.sleep(for: .seconds(4)) } catch { return }
                UIView.animate(withDuration: 0.3) { self?.pictureButton.alpha = 0 }
            }
        }

        private func togglePicture() {
            showPictureButton()
            web.evaluateJavaScript("""
                (() => {
                    const video = document.querySelector("video"), mode = "picture-in-picture"
                    if (!video?.webkitSetPresentationMode) return
                    video.disablePictureInPicture = false
                    video.webkitSetPresentationMode(video.webkitPresentationMode === mode ? "inline" : mode)
                })(); null
                """)
        }

        func show(_ channel: String) {
            guard channel != self.channel else { return }
            self.channel = channel
            load()
        }

        func close() {
            hiding?.cancel()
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

        // Picture in picture cannot be started here: the web view would take
        // itself to be in it, but there is no window, and it stops taking taps.
        @objc private func leaving() { (resumes, leftAt) = (playing, nil) }

        @objc private func left() { leftAt = .now }

        /// The web view pauses the video when the app goes to the background or
        /// the phone is locked, but lets it be started again. Later pauses are
        /// the user's.
        private func pausedWhileAway() {
            guard resumes else { return }
            if let leftAt, -leftAt.timeIntervalSinceNow > 2 { resumes = false } else { resume() }
        }

        @objc private func cameBack() {
            if resumes { resume() }
            // The small window is not needed any more.
            if leftAt != nil {
                web.evaluateJavaScript("""
                    (() => {
                        const video = document.querySelector("video")
                        if (video?.webkitPresentationMode === "picture-in-picture") video.webkitSetPresentationMode("inline")
                    })(); null
                    """)
            }
            (resumes, leftAt) = (false, nil)
        }

        /// Not in the small window, where the user may have paused it.
        private func resume() {
            web.evaluateJavaScript("""
                (() => {
                    const video = document.querySelector("video")
                    if (video && video.webkitPresentationMode !== "picture-in-picture") video.play()
                })(); null
                """)
        }

        func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
            let event = message.body as? String
            if event == "tap" { return showPictureButton() }
            if event == "playing", !playing { showPictureButton() }
            playing = event == "playing"
            if event == "pause", UIApplication.shared.applicationState != .active { pausedWhileAway() }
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

/// The user's login on Twitch's website, which the players use. It comes from
/// signing in to the chat, and is kept by the web view.
@MainActor
final class PlayerAccount: NSObject, ObservableObject, WKHTTPCookieStoreObserver {
    static let shared = PlayerAccount()
    static let signInPage = URL(string: "https://www.twitch.tv/login")!
    @Published private(set) var signedIn = false
    /// Counts sign-ins and sign-outs, after which the player has to load again.
    @Published private(set) var changes = 0
    @Published var signingIn = false
    private let store = WKWebsiteDataStore.default()
    /// Whether it is known if the user was signed in when the app started.
    private var known = false

    private override init() {
        super.init()
        store.httpCookieStore.add(self)
        cookiesDidChange(in: store.httpCookieStore)
    }

    nonisolated func cookiesDidChange(in cookies: WKHTTPCookieStore) {
        Task { @MainActor in
            let has = await token() != nil
            if has, !signedIn, known { changes += 1 }
            if has { signingIn = false }
            (signedIn, known) = (has, true)
        }
    }

    /// What the website knows the user by. Only for requests to Twitch.
    func token() async -> String? {
        await store.httpCookieStore.allCookies().first {
            $0.name == "auth-token" && ($0.domain == "twitch.tv" || $0.domain.hasSuffix(".twitch.tv"))
        }?.value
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
