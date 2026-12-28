import SwiftUI

/// A message that a moderator does something about.
struct ModeratedMessage: Identifiable {
    let row: Row
    var id: UInt64 { row.key }

    /// Whether it can be pinned.
    var isThere: Bool { !row.id.isEmpty && !row.deleted }
    /// The messages of other moderators and the broadcaster can only be pinned.
    var canDelete: Bool { isThere && (row.own || !row.moderates) }
    var canBan: Bool { !row.own && !row.moderates }

    /// `nil` if there is nothing to do about it.
    init?(_ row: Row) {
        self.row = row
        if row.login.isEmpty || (!canBan && !isThere) { return nil }
    }
}

extension ModerationError {
    var explanation: String {
        switch self {
        case .SignedOut: String(localized: "You are not signed in.")
        case .NotAllowed: String(localized: "Sign in again to allow the app to moderate.")
        case .Refused(let reason): String(localized: "Twitch refused it: \(reason)")
        case .Failed: String(localized: "That did not work. Try again in a moment.")
        }
    }
}

/// Slides in from the bottom, with what a moderator can do about a message and
/// its sender.
struct ModerationView: View {
    let message: ModeratedMessage
    let chat: Chat
    @State private var typed = ""
    @State private var badTimeout = false
    @State private var running = false
    @State private var error: ModerationError?
    @State private var height: CGFloat = 400
    @Environment(\.dismiss) private var dismiss

    private static let timeouts: [(label: String, secs: UInt64)] = [
        ("1s", 1), ("10s", 10), ("1m", 60), ("10m", 600), ("30m", 1800), ("1h", 3600), ("2h", 7200), ("3h", 10800),
    ]

    @ObservedObject private var preferences = PreferencesModel.shared

    private var row: Row { message.row }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                header
                if let error { problem(error) }
                Group {
                    if message.isThere {
                        VStack(spacing: 0) {
                            action("Pin message", "pin") { .pin(message: row.id) }
                            if message.canDelete {
                                Divider().padding(.leading, 16)
                                action("Delete message", "trash") { .delete(message: row.id) }
                            }
                        }
                        .background(Color(preferences.values.color(\.field)), in: .rect(cornerRadius: 12))
                    }
                    if message.canBan {
                        timeout
                        VStack(spacing: 0) {
                            action("Permanently ban", "nosign") { .ban(login: row.login, userId: row.userId) }
                                .foregroundStyle(Color(preferences.values.color(\.red)))
                            Divider().padding(.leading, 16)
                            // Always there: Twitch does not tell moderators who is banned.
                            action("Remove timeout or ban", "arrow.uturn.backward") {
                                .unban(login: row.login, userId: row.userId)
                            }
                        }
                        .background(Color(preferences.values.color(\.field)), in: .rect(cornerRadius: 12))
                    }
                }
                .disabled(running)
            }
            .padding(.horizontal, 16)
            .padding(.top, 28)
            .padding(.bottom, 16)
            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
        }
        .scrollBounceBehavior(.basedOnSize)
        .sheetColors()
        .presentationDetents([.height(height)])
        .presentationDragIndicator(.visible)
    }

    private var header: some View {
        HStack(alignment: .top) {
            VStack(alignment: .leading, spacing: 4) {
                Text(verbatim: row.name).font(.headline)
                if !row.text.isEmpty {
                    Text(verbatim: row.text)
                        .font(.subheadline)
                        .foregroundStyle(Color(preferences.values.color(\.muted)))
                        .lineLimit(5)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if running { ProgressView() }
        }
    }

    private var timeout: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Label("Timeout", systemImage: "clock")
                Spacer()
                TextField("Custom", text: $typed)
                    .multilineTextAlignment(.trailing)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .submitLabel(.done)
                    .onSubmit(runTyped)
                    .onChange(of: typed) { badTimeout = false }
                if !typed.isEmpty { Button("Apply", action: runTyped) }
            }
            .frame(minHeight: 44)
            if badTimeout {
                Text("Type seconds, or like 10m or 1h30m. Two weeks at most.")
                    .font(.footnote)
                    .foregroundStyle(Color(preferences.values.color(\.red)))
            }
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 64), spacing: 8)], spacing: 8) {
                ForEach(Self.timeouts, id: \.secs) { time in
                    Button { run(timeout(time.secs)) } label: {
                        Text(verbatim: time.label)
                            .frame(maxWidth: .infinity, minHeight: 40)
                            .background(Color(preferences.values.color(\.field)), in: .capsule)
                            .contentShape(.capsule)
                    }
                    .buttonStyle(.plain)
                }
            }
        }
        .padding(.horizontal, 16)
        .padding(.bottom, 12)
        .background(Color(preferences.values.color(\.field)), in: .rect(cornerRadius: 12))
    }

    private func action(_ title: LocalizedStringKey, _ symbol: String, _ action: @escaping () -> Moderation) -> some View {
        Button { run(action()) } label: {
            Label(title, systemImage: symbol)
                .padding(.horizontal, 16)
                .frame(maxWidth: .infinity, minHeight: 48, alignment: .leading)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
    }

    @ViewBuilder private func problem(_ error: ModerationError) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(error.explanation)
            .font(.footnote)
            .foregroundStyle(Color(preferences.values.color(\.red)))
            if error == .SignedOut || error == .NotAllowed { Button("Sign in", action: signIn) }
        }
    }

    private func timeout(_ secs: UInt64) -> Moderation {
        .timeout(login: row.login, userId: row.userId, secs: secs)
    }

    private func runTyped() {
        guard !typed.allSatisfy(\.isWhitespace) else { return }
        if let secs = timeoutSecs(typed: typed) { run(timeout(secs)) } else { badTimeout = true }
    }

    private func run(_ action: Moderation) {
        guard !running else { return }
        running = true
        error = nil
        Task {
            do {
                try await chat.moderate(action)
                dismiss()
            } catch {
                self.error = error as? ModerationError ?? .Failed
            }
            running = false
        }
    }

    private func signIn() {
        dismiss()
        Task {
            // Its page is not shown while this one is still closing.
            try? await Task.sleep(for: .seconds(0.7))
            SignInModel.shared.start()
        }
    }
}
