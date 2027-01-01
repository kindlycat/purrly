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
    @AppStorage(showsDelayKey) private var showsDelay = true
    @AppStorage(NativePlayer.qualityKey) private var quality = NativePlayer.auto
    @AppStorage(NativePlayer.limitKey) private var limit = NativePlayer.defaultLimit
    @AppStorage(NativePlayer.cellularLimitKey) private var cellularLimit = NativePlayer.defaultLimit
    @ObservedObject private var cellular = Cellular.shared
    @ObservedObject private var account = PlayerAccount.shared
    @State private var problem: StreamProblem?
    @State private var attempt = 0
    @State private var muted = false
    /// Whether the user paused the stream. Another player then does not start it.
    @State private var paused = false
    @State private var page: TwitchPage?
    // Kept here, as the player may be replaced while a clip is made.
    @State private var makesClip = false
    /// The address of the clip that was just made.
    @State private var clip: String?
    @State private var clipError: ClipError?

    var body: some View {
        Group {
            switch kind {
            case .twitch:
                WebPlayer(
                    channel: channel, fills: fills, styled: styled, showsDelay: showsDelay, problem: $problem, page: $page
                )
                .id([attempt, account.changes, styled ? 1 : 0, styled && showsDelay ? 1 : 0])
            case .native:
                NativePlayer(
                    channel: channel, fills: fills, quality: $quality, limit: cellular.isUsed ? cellularLimit : limit,
                    muted: $muted, paused: $paused, fullScreen: $fullScreen, problem: $problem, page: $page, makesClip: makesClip, makeClip: makeClip
                )
                .id([attempt, account.changes])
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
        .sheet(item: $page) { TwitchPageView(page: $0) }
        .alert("The clip was made", isPresented: isSet($clip), presenting: clip) { clip in
            Button("Copy the link") { UIPasteboard.general.string = clip }
            Button("Show") { page = .clip(clip) }
            Button("Done", role: .cancel) {}
        }
        .alert("The clip could not be made", isPresented: isSet($clipError), presenting: clipError) { error in
            if error == .SignedOut || error == .NotAllowed {
                Button("Not now", role: .cancel) {}
                Button("Sign in") {
                    // The page to sign in belongs to the menu, which is not there
                    // in full screen.
                    fullScreen = false
                    Task {
                        try? await Task.sleep(for: .seconds(0.7))
                        SignInModel.shared.start()
                    }
                }
            } else {
                Button("OK", role: .cancel) {}
            }
        } message: { error in
            switch error {
            case .SignedOut: Text("Sign in to make clips.")
            case .NotAllowed: Text("Sign in again to allow the app to make clips.")
            case .Refused: Text("The channel is offline, or does not let you make clips.")
            case .Failed: Text("Try again in a moment.")
            }
        }
        // The message covers the button to leave it.
        .onChange(of: problem) { if problem != nil { fullScreen = false } }
        .onChange(of: channel) { problem = nil }
        .onChange(of: kind) { (problem, paused) = (nil, false) }
        .onChange(of: account.changes) { problem = nil }
        // The other player stays as it is.
        .onChange(of: styled) { if kind == .twitch { problem = nil } }
        .onChange(of: showsDelay) { if kind == .twitch, styled { problem = nil } }
    }

    private func isSet<T>(_ value: Binding<T?>) -> Binding<Bool> {
        Binding { value.wrappedValue != nil } set: { if !$0 { value.wrappedValue = nil } }
    }

    private func makeClip() {
        guard !makesClip else { return }
        makesClip = true
        Task {
            do { clip = try await client.makeClip(login: channel) } catch { clipError = error as? ClipError ?? .Failed }
            makesClip = false
        }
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
    /// Only when it is styled.
    let showsDelay: Bool
    @Binding var problem: StreamProblem?
    @Binding var page: TwitchPage?

    func makeCoordinator() -> Coordinator { Coordinator(channel, styled: styled, showsDelay: showsDelay) }

    func makeUIView(context: Context) -> WKWebView {
        context.coordinator.failed = { problem = .failed }
        context.coordinator.offline = { problem = .offline }
        // A stream that drops for a moment comes back.
        context.coordinator.plays = { if problem == .offline { problem = nil } }
        context.coordinator.show = { page = $0 }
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
        var offline: () -> Void = {}
        var plays: () -> Void = {}
        var show: (TwitchPage) -> Void = { _ in }
        private var channel: String
        /// A window that the player opened without an address.
        private var blank: BlankWindow?
        private var playing = false
        /// Asks whether the channel is still live.
        private var asking: Task<Void, Never>?
        /// Whether to go on playing when the app is back.
        private var resumes = false
        /// When the app went to the background.
        private var leftAt: Date?
        /// Starts the video again a moment after the system paused it.
        private var restarting: Task<Void, Never>?
        /// Keeps the app awake until then: nothing is heard meanwhile.
        private var awake = UIBackgroundTaskIdentifier.invalid
        /// For picture in picture, which Twitch's player has no button for. Shown
        /// for a while after a tap, like the buttons of the player.
        private let pictureButton = UIButton(configuration: .gray())
        private var hiding: Task<Void, Never>?

        init(_ channel: String, styled: Bool, showsDelay: Bool) {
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
                {
                    // Where the stream ends, the page may just let the picture stand still.
                    let shown, still = 0
                    setInterval(() => {
                        const video = document.querySelector("video"), ad = document.querySelector('[data-a-target^="video-ad"]')
                        const stands = video?.currentTime > 0 && video.currentTime === shown && (!video.paused || video.ended) && !ad
                        shown = video?.currentTime
                        still = stands ? still + 1 : 0
                        if (still % 5 === 3) webkit.messageHandlers.player.postMessage("stands")
                    }, 1000)
                }
                """, injectionTime: .atDocumentStart, forMainFrameOnly: true))
            configuration.userContentController.addUserScript(
                WKUserScript(source: keepPlaying, injectionTime: .atDocumentStart, forMainFrameOnly: true))
            configuration.userContentController.addUserScript(
                WKUserScript(source: lowDelay, injectionTime: .atDocumentStart, forMainFrameOnly: true))
            if styled {
                configuration.userContentController.addUserScript(
                    WKUserScript(source: playerStyle, injectionTime: .atDocumentStart, forMainFrameOnly: true))
                pictureButton.configuration?.cornerStyle = .capsule
            }
            if styled, showsDelay {
                configuration.userContentController.addUserScript(
                    WKUserScript(source: playerDelay, injectionTime: .atDocumentStart, forMainFrameOnly: true))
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
            asking?.cancel()
            restarting?.cancel()
            letSleep()
            blank = nil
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
            asking?.cancel()
            asking = nil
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
        @objc private func leaving() {
            (resumes, leftAt) = (playing, nil)
            if playing { web.evaluateJavaScript("window.purrlyAway = true; null") }
        }

        @objc private func left() {
            leftAt = .now
            if resumes { stayAwake() }
        }

        /// The web view pauses the video when the app goes to the background or
        /// the phone is locked, but lets it be started again. Later pauses are
        /// the user's.
        private func pausedWhileAway() {
            guard resumes else { return }
            if let leftAt, -leftAt.timeIntervalSinceNow > 3 {
                resumes = false
                return
            }
            // Not at once: the phone is still being locked.
            restarting?.cancel()
            restarting = Task { [weak self] in
                do { try await Task.sleep(for: .seconds(0.3)) } catch { return }
                guard let self else { return }
                // Still in front, such as below the Control Center: paused there.
                if leftAt == nil { resumes = false } else { resume() }
            }
        }

        @objc private func cameBack() {
            restarting?.cancel()
            letSleep()
            web.evaluateJavaScript("window.purrlyAway = false; null")
            if resumes { resume() }
            // The page has to know if the user paused it meanwhile.
            web.evaluateJavaScript("""
                for (const video of window.purrlyPaused ?? [])
                    if (video.paused) video.dispatchEvent(new Event("pause"))
                window.purrlyPaused?.clear(); null
                """)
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

        private func stayAwake() {
            letSleep()
            awake = UIApplication.shared.beginBackgroundTask { [weak self] in
                MainActor.assumeIsolated { self?.letSleep() }
            }
            Task { [weak self] in
                try? await Task.sleep(for: .seconds(10))
                self?.letSleep()
            }
        }

        private func letSleep() {
            guard awake != .invalid else { return }
            UIApplication.shared.endBackgroundTask(awake)
            awake = .invalid
        }

        /// Not in the small window, where the user may have paused it.
        private func resume() {
            web.evaluateJavaScript("""
                (() => {
                    const video = document.querySelector("video")
                    if (video && video.webkitPresentationMode !== "picture-in-picture")
                        video.play().catch(() => {})
                })(); null
                """)
        }

        func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
            let event = message.body as? String
            if event == "tap" { return showPictureButton() }
            if event == "stands" { return askIfLive() }
            if event == "playing", !playing { showPictureButton() }
            playing = event == "playing"
            if playing {
                asking?.cancel()
                asking = nil
                plays()
                restarting?.cancel()
                // Started on the lock screen.
                if UIApplication.shared.applicationState != .active { resumes = true }
            }
            if event == "pause", UIApplication.shared.applicationState != .active { pausedWhileAway() }
        }

        /// The stream stopped by itself, maybe for good. The page does not tell.
        private func askIfLive() {
            guard asking == nil else { return }
            let channel = channel
            asking = Task { [weak self] in
                var isOver = false
                do { isOver = try await client.streamInfo(login: channel) == nil } catch {}
                guard !Task.isCancelled, let self else { return }
                asking = nil
                guard isOver, channel == self.channel else { return }
                playing = false
                offline()
            }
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
            // The player opens windows to subscribe and for clips. Those stay in
            // the app, where the user is logged in. Other sites, such as of ads,
            // open in the browser, which shows their address.
            let url = action.request.url
            let isBlank = url.map { $0.absoluteString.isEmpty || $0.scheme == "about" } ?? true
            guard action.navigationType != .linkActivated, isBlank || url.map(Self.isTwitch) == true else {
                if let url { open(url) }
                return nil
            }
            // Without what was added for the player.
            configuration.userContentController = WKUserContentController()
            let web = WKWebView(frame: .zero, configuration: configuration)
            if isBlank {
                blank = BlankWindow(web) { [weak self] url in
                    guard let self else { return false }
                    let stays = Self.isTwitch(url)
                    if stays { show(TwitchPage(web)) } else { open(url) }
                    blank = nil
                    return stays
                }
            } else {
                show(TwitchPage(web))
            }
            return web
        }

        private static func isTwitch(_ url: URL) -> Bool {
            guard url.scheme == "https", let host = url.host()?.lowercased() else { return false }
            return host == "twitch.tv" || host.hasSuffix(".twitch.tv")
        }

        private func open(_ url: URL) {
            if url.scheme == "https" { UIApplication.shared.open(url) }
        }
    }
}

/// A window that is only shown once it is known what it leads to.
@MainActor
private final class BlankWindow: NSObject, WKNavigationDelegate {
    private let web: WKWebView
    /// Told the first address. Returns whether to load it here.
    private let found: (URL) -> Bool

    init(_ web: WKWebView, found: @escaping (URL) -> Bool) {
        (self.web, self.found) = (web, found)
        super.init()
        web.navigationDelegate = self
    }

    func webView(_ web: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
        guard action.targetFrame?.isMainFrame == true, let url = action.request.url,
              !url.absoluteString.isEmpty, url.scheme != "about"
        else { return .allow }
        return found(url) ? .allow : .cancel
    }
}

/// Keeps the page from noticing that the video is paused while the app is away.
/// It would drop what is loaded, and the video could not be started again: not
/// by us after the system paused it, nor with the button of the lock screen.
/// The page also pauses a video that starts while it is hidden.
private let keepPlaying = """
    {
        const pause = HTMLMediaElement.prototype.pause
        HTMLMediaElement.prototype.pause = function () {
            if (!window.purrlyAway) pause.call(this)
        }
        window.purrlyPaused = new Set()
        // Before any listener of the page.
        window.addEventListener("pause", event => {
            if (!window.purrlyAway || !(event.target instanceof HTMLMediaElement)) return
            event.stopImmediatePropagation()
            window.purrlyPaused.add(event.target)
            webkit.messageHandlers.player.postMessage("pause")
        }, true)
    }
    """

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
    @Published private(set) var signedIn = false
    /// Counts sign-ins and sign-outs, after which the player has to load again.
    @Published private(set) var changes = 0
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
            // Told often, mostly about other cookies.
            if signedIn != has { signedIn = has }
            known = true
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

/// Which channel's stream is shown. It is not kept for the next start.
@MainActor
final class Watching: ObservableObject {
    static let shared = Watching()
    /// The setting: whether there is a player at all.
    static let showKey = "showsPlayer"
    /// The setting: whether it opens by itself for a channel that goes live.
    static let autoKey = "opensStreams"

    /// It stays when another tab is selected.
    @Published private(set) var channel: String?
    /// The user hid the player, so it does not open by itself any more.
    private var hidden = false
    /// Whether the channel was live while it was shown.
    private var wasLive = false
    private var offlineSince: Date?

    private var opensByItself: Bool {
        [Self.showKey, Self.autoKey].allSatisfy { UserDefaults.standard.object(forKey: $0) as? Bool ?? true }
    }

    func show(_ channel: String) {
        hidden = false
        set(channel)
    }

    func hide() {
        hidden = true
        set(nil)
    }

    /// Its tab was closed, or the player was turned off.
    func close() { set(nil) }

    /// A setting of the player was turned on, which takes back that the player was hidden.
    func turnedOn(live: [String], selected: String?) {
        hidden = false
        open(live, selected: selected)
    }

    /// Called after each check of who is live. `new` are those that were not at
    /// the check before. Only the channel of the current tab opens the player.
    func checked(live: Set<String>, new: [String], selected: String?) {
        if let channel {
            if live.contains(channel) {
                wasLive = true
                offlineSince = nil
            } else if wasLive {
                // A stream that drops for a moment comes back.
                let since = offlineSince ?? .now
                offlineSince = since
                if since.timeIntervalSinceNow < -50 { set(nil) }
            }
        }
        open(new, selected: selected)
    }

    private func open(_ candidates: [String], selected: String?) {
        guard channel == nil, !hidden, opensByItself else { return }
        guard let selected, candidates.contains(selected) else { return }
        set(selected)
        wasLive = true
    }

    private func set(_ new: String?) {
        channel = new
        wasLive = false
        offlineSince = nil
    }
}
