import OSLog
import SwiftUI
import WebKit

/// The account in use, for the screens.
@MainActor
final class AccountModel: ObservableObject {
    static let shared = AccountModel()
    @Published fileprivate(set) var state = client.account()
}

/// Keeps the account in the Keychain, on this phone only.
final class Keychain: AccountKeeper {
    private static let item: [CFString: Any] = [
        kSecClass: kSecClassGenericPassword,
        kSecAttrService: "account",
        kSecAttrAccount: "twitch",
        kSecUseDataProtectionKeychain: true,
    ]

    init() {
        // The Keychain may outlive the app: someone who installs it again does
        // not expect to be signed in.
        if !UserDefaults.standard.bool(forKey: "started before") {
            save(account: nil)
            UserDefaults.standard.set(true, forKey: "started before")
        }
    }

    func load() -> String? {
        var found: CFTypeRef?
        let status = SecItemCopyMatching(Self.item.merging([kSecReturnData: true]) { $1 } as CFDictionary, &found)
        if status != errSecItemNotFound { check(status, "load") }
        return (found as? Data).map { String(decoding: $0, as: UTF8.self) }
    }

    func save(account: String?) {
        guard let account else {
            let status = SecItemDelete(Self.item as CFDictionary)
            if status != errSecItemNotFound { check(status, "delete") }
            return
        }
        let content: [CFString: Any] = [
            kSecValueData: Data(account.utf8),
            kSecAttrAccessible: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        ]
        // Changed in place, so that there is always one of the two.
        var status = SecItemUpdate(Self.item as CFDictionary, content as CFDictionary)
        if status == errSecItemNotFound {
            status = SecItemAdd(Self.item.merging(content) { $1 } as CFDictionary, nil)
        }
        check(status, "save")
    }

    func changed(account: AccountState) {
        Task { @MainActor in AccountModel.shared.state = account }
    }

    private func check(_ status: OSStatus, _ what: String) {
        guard status != errSecSuccess else { return }
        Logger(subsystem: "purrly", category: "account").error("Keychain, \(what, privacy: .public): \(status)")
    }
}

/// The menu at the end of the tabs. Also shows what belongs to signing in.
struct MainMenu: View {
    let openChannel: () -> Void
    @ObservedObject private var account = AccountModel.shared
    @ObservedObject private var signIn = SignInModel.shared
    @ObservedObject private var player = PlayerAccount.shared
    @State private var expired = false
    @State private var settings = false

    var body: some View {
        Group {
            if signIn.running {
                ProgressView().frame(width: 22, height: 44)
            } else {
                Menu {
                    Button("New tab", systemImage: "plus", action: openChannel)
                    Button("Settings", systemImage: "gearshape") { settings = true }
                    if case .signedIn(_, let name) = account.state {
                        Section("Signed in as \(name)") {
                            Button("Sign out", systemImage: "rectangle.portrait.and.arrow.right", role: .destructive) {
                                client.signOut()
                                player.signOut()
                            }
                        }
                    } else {
                        Button("Sign in to Twitch", systemImage: "person.crop.circle") { signIn.start() }
                        // From one of its pages, or left from an earlier sign-in.
                        if player.signedIn {
                            Button(
                                "Sign out of Twitch's website", systemImage: "rectangle.portrait.and.arrow.right",
                                role: .destructive
                            ) { player.signOut() }
                        }
                    }
                } label: {
                    Image(systemName: "ellipsis").rotationEffect(.degrees(90))
                        // As wide as the dots, not as before they were turned.
                        .frame(width: 4).padding(.leading, 5).padding(.trailing, 12).frame(height: 44)
                        .contentShape(.rect)
                }
                // In the order above, also when it opens upwards.
                .menuOrder(.fixed)
                .accessibilityLabel("Menu")
            }
        }
        .sheet(isPresented: $signIn.showsPage, onDismiss: signIn.pageClosed) {
            if let address = signIn.address {
                SignInPage(title: "Sign in to Twitch", address: address)
            }
        }
        .fullScreenCover(isPresented: $settings) { SettingsView() }
        .alert("The sign-in was not completed", isPresented: $signIn.failed) {
            Button("Cancel", role: .cancel) {}
            Button("Try again") { signIn.start() }
        }
        .alert("Please sign in again", isPresented: $expired) {
            Button("Not now", role: .cancel) {}
            Button("Sign in") { signIn.start() }
        } message: {
            Text("Twitch no longer accepts your sign-in.")
        }
        .onChange(of: account.state) {
            Task {
                // An alert is not shown while the list of live channels still closes.
                if account.state == .expired { try? await Task.sleep(for: .seconds(0.7)) }
                expired = account.state == .expired
            }
        }
    }
}

@MainActor
final class SignInModel: ObservableObject {
    static let shared = SignInModel()
    @Published private(set) var running = false
    @Published var failed = false
    @Published var showsPage = false
    private(set) var address: URL?
    private var signIn: SignIn?

    /// Shows Twitch's page in a web view of the app. The user is then also
    /// logged in on Twitch's website, which the players need to know that
    /// someone is subscribed.
    func start() {
        guard !running else { return }
        let signIn = client.signIn()
        guard let url = URL(string: signIn.address()) else { return }
        (self.signIn, address, running) = (signIn, url, true)
        // Twitch leads back to an address that the core answers.
        Task {
            do {
                try await signIn.approved()
                showsPage = false
                try await signIn.finish()
            } catch {
                showsPage = false
                if error as? SignInError != .Cancelled {
                    // An alert is not shown while the page is still closing.
                    try? await Task.sleep(for: .seconds(0.7))
                    failed = true
                }
            }
            running = false
        }
        showsPage = true
    }

    func pageClosed() { signIn?.cancel() }
}

/// A page of Twitch to log in on.
struct SignInPage: View {
    let title: LocalizedStringKey
    let address: URL
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Page(address: address)
                .ignoresSafeArea(edges: .bottom)
                .navigationTitle(title)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                }
        }
    }

    private struct Page: UIViewRepresentable {
        let address: URL

        func makeUIView(context: Context) -> WKWebView {
            let web = WKWebView()
            web.load(URLRequest(url: address))
            return web
        }

        func updateUIView(_ web: WKWebView, context: Context) {}
    }
}
