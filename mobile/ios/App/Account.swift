import AuthenticationServices
import OSLog
import SwiftUI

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

/// Signs in, or shows who is signed in.
struct AccountButton: View {
    @ObservedObject private var account = AccountModel.shared
    @ObservedObject private var signIn = SignInModel.shared
    @ObservedObject private var player = PlayerAccount.shared
    @State private var expired = false

    var body: some View {
        Group {
            if signIn.running {
                ProgressView().frame(width: 44, height: 44)
            } else if case .signedIn(_, let name) = account.state {
                Menu {
                    Section("Signed in as \(name)") {
                        Button("Sign out", systemImage: "rectangle.portrait.and.arrow.right", role: .destructive) {
                            client.signOut()
                            player.signOut()
                        }
                    }
                    Section("Stream") {
                        if player.signedIn {
                            Button("Sign out of the player", systemImage: "play.slash") { player.signOut() }
                        } else {
                            Button("Sign in to the player", systemImage: "play.rectangle") { player.signingIn = true }
                        }
                    }
                } label: { icon("person.crop.circle.fill") }
                .accessibilityLabel("Account: \(name)")
            } else {
                Button { signIn.start() } label: { icon("person.crop.circle") }
                    .accessibilityLabel("Sign in to Twitch")
            }
        }
        .sheet(isPresented: $player.signingIn) { PlayerSignIn() }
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
        .onChange(of: account.state) { expired = account.state == .expired }
    }

    private func icon(_ name: String) -> some View {
        Image(systemName: name).font(.title3).frame(width: 44, height: 44)
    }
}

@MainActor
final class SignInModel: NSObject, ObservableObject, ASWebAuthenticationPresentationContextProviding {
    static let shared = SignInModel()
    @Published private(set) var running = false
    @Published var failed = false

    /// Shows Twitch's page in a window of the system, which has the user's
    /// Twitch login from Safari and keeps the password from us.
    func start() {
        let signIn = client.signIn()
        guard !running, let url = URL(string: signIn.address()) else { return }
        running = true
        // Twitch leads back to an address that the core answers, so the window
        // itself waits for none. It only ends early when the user closes it.
        let web = ASWebAuthenticationSession(url: url, callbackURLScheme: nil) { _, _ in signIn.cancel() }
        web.presentationContextProvider = self
        Task {
            do {
                try await signIn.approved()
                web.cancel()
                try await signIn.finish()
            } catch {
                web.cancel()
                failed = error as? SignInError != .Cancelled
            }
            running = false
        }
        if !web.start() { signIn.cancel() }
    }

    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        return scenes.first { $0.activationState == .foregroundActive }?.keyWindow ?? ASPresentationAnchor()
    }
}
