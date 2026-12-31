import SwiftUI
import WebKit

/// A page of Twitch's website, for what the app cannot do itself. The user is
/// logged in there from signing in to the chat.
struct TwitchPage: Identifiable {
    let id = UUID()
    let web: WKWebView

    init(_ web: WKWebView) { self.web = web }

    private init(_ address: String) {
        web = WKWebView()
        if let url = URL(string: address) { web.load(URLRequest(url: url)) }
    }

    /// The channel, with a button to follow it.
    static func channel(_ login: String) -> Self { Self("https://m.twitch.tv/\(login)/home") }

    /// To subscribe, or to give a sub to others.
    static func subscribe(_ login: String) -> Self { Self("https://www.twitch.tv/subs/\(login)") }

    /// The chat, with the prediction or poll to take part in. Phones are led away
    /// from the page of the channel that has it.
    static func chat(_ login: String) -> Self { Self("https://www.twitch.tv/popout/\(login)/chat") }

    /// To report a user.
    static func report(_ login: String) -> Self { Self("https://www.twitch.tv/\(login)/report") }

    static func clip(_ address: String) -> Self { Self(address) }
}

struct TwitchPageView: View {
    let page: TwitchPage
    /// A window that the page opened, shown over it.
    @State private var window: TwitchPage?
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Page(web: page.web, open: { window = TwitchPage($0) }, close: close)
                .ignoresSafeArea(edges: .bottom)
                .navigationTitle(Text(verbatim: "Twitch"))
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
                }
        }
        .sheet(item: $window) { TwitchPageView(page: $0) }
    }

    private func close(_ web: WKWebView) {
        if web === page.web { dismiss() } else if web === window?.web { window = nil }
    }

    private struct Page: UIViewRepresentable {
        let web: WKWebView
        let open: (WKWebView) -> Void
        let close: (WKWebView) -> Void

        func makeCoordinator() -> Coordinator { Coordinator(open: open, close: close) }

        func makeUIView(context: Context) -> WKWebView {
            web.uiDelegate = context.coordinator
            return web
        }

        func updateUIView(_ web: WKWebView, context: Context) {}

        @MainActor
        final class Coordinator: NSObject, WKUIDelegate {
            private let open: (WKWebView) -> Void
            private let close: (WKWebView) -> Void

            init(open: @escaping (WKWebView) -> Void, close: @escaping (WKWebView) -> Void) {
                (self.open, self.close) = (open, close)
            }

            /// Links stay in the same window. Scripts get one of their own: they may
            /// set its address later, or wait for its answer, such as to pay.
            func webView(
                _ web: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
                for action: WKNavigationAction, windowFeatures: WKWindowFeatures
            ) -> WKWebView? {
                guard action.navigationType != .linkActivated else {
                    web.load(action.request)
                    return nil
                }
                let window = WKWebView(frame: .zero, configuration: configuration)
                // Until it is shown, as it may be closed before.
                window.uiDelegate = self
                open(window)
                return window
            }

            func webViewDidClose(_ web: WKWebView) { close(web) }
        }
    }
}
