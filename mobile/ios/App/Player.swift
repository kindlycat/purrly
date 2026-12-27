import SwiftUI
import WebKit

/// The stream of a channel, in Twitch's own player. It takes a lot of memory,
/// all of which is freed once this is no longer shown.
struct PlayerView: View {
    let channel: String
    /// Whether it takes all the room there is, or as much as its width needs.
    let fills: Bool
    @State private var failed = false
    @State private var attempt = 0

    var body: some View {
        WebPlayer(channel: channel, fills: fills, failed: $failed)
            .id(attempt)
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
        /// The channel to be shown, and the one the player was told of.
        private var channel: String
        private var told: String
        private var ready = false
        private var playing = false
        /// Whether to go on playing when the app is back.
        private var resumes = false

        init(_ channel: String) {
            (self.channel, told) = (channel, channel)
            let configuration = WKWebViewConfiguration()
            configuration.allowsInlineMediaPlayback = true
            configuration.mediaTypesRequiringUserActionForPlayback = []
            configuration.preferences.isElementFullscreenEnabled = true
            web = WKWebView(frame: .zero, configuration: configuration)
            super.init()
            configuration.userContentController.add(self, name: "player")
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
            self.channel = channel
            guard ready, told != channel else { return }
            told = channel
            web.evaluateJavaScript("player.setChannel(\(quoted(channel))); player.play()")
        }

        func close() {
            NotificationCenter.default.removeObserver(self)
            // It keeps this object, which keeps the view.
            web.configuration.userContentController.removeAllScriptMessageHandlers()
            web.stopLoading()
            web.loadHTMLString("", baseURL: nil)
        }

        /// Twitch wants to know which site its player is on.
        private static let site = URL(string: "https://localhost/")!

        private func load() {
            (ready, playing, told) = (false, false, channel)
            web.loadHTMLString("""
                <!DOCTYPE html>
                <meta name="viewport" content="width=device-width, initial-scale=1">
                <style>body { margin: 0; background: #000 } #player { position: fixed; inset: 0 }</style>
                <div id="player"></div>
                <script>const say = what => webkit.messageHandlers.player.postMessage(what)</script>
                <script src="https://player.twitch.tv/js/embed/v1.js" onerror="say('failed')"></script>
                <script>
                const player = new Twitch.Player("player", {
                    channel: \(quoted(channel)), parent: ["localhost"], width: "100%", height: "100%", autoplay: true
                })
                for (const event of ["READY", "PLAYING", "PAUSE", "ENDED", "OFFLINE"])
                    player.addEventListener(Twitch.Player[event], () => say(event))
                </script>
                """, baseURL: Self.site)
        }

        private func quoted(_ text: String) -> String {
            let data = try? JSONEncoder().encode(text)
            return data.map { String(decoding: $0, as: UTF8.self) } ?? "\"\""
        }

        @objc private func leaving() { resumes = playing }

        /// The system pauses the stream while the app is in the background.
        @objc private func cameBack() {
            if resumes, ready { web.evaluateJavaScript("player.play()") }
            resumes = false
        }

        func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
            switch message.body as? String {
            case "READY":
                ready = true
                show(channel)
            case "PLAYING": playing = true
            case "failed": failed()
            default: playing = false
            }
        }

        func webView(_ web: WKWebView, didFail navigation: WKNavigation!, withError error: Error) { failed() }

        /// The system may end the player when memory is short.
        func webViewWebContentProcessDidTerminate(_ web: WKWebView) { load() }

        /// Links in the player open outside of the app.
        func webView(
            _ web: WKWebView, decidePolicyFor action: WKNavigationAction
        ) async -> WKNavigationActionPolicy {
            guard let frame = action.targetFrame, frame.isMainFrame, let url = action.request.url else { return .allow }
            if url.host() == Self.site.host() || url.scheme == "about" { return .allow }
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
