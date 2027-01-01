import SwiftUI

/// The state of the connection and what failed, in rows like those of the
/// desktop app.
struct StatusRows: View {
    @ObservedObject var chat: Chat
    @ObservedObject var draft: Draft
    @ObservedObject private var preferences = PreferencesModel.shared
    @ObservedObject private var account = AccountModel.shared

    private enum Severity { case progress, warning, error }

    var body: some View {
        VStack(spacing: 0) {
            switch chat.connection {
            case .connecting:
                row(.progress, "Connecting…") {}
            case .disconnected:
                row(.warning, "No connection to the chat") { button("Retry") { chat.reconnect() } }
            case .connected: EmptyView()
            }
            if case .signedIn = account.state, let problem = draft.problem {
                row(.error, problem) { dismiss { draft.dismissProblem() } }
            }
            if chat.history == .failed {
                row(.warning, "Earlier messages could not be loaded") {
                    button("Retry") { chat.retryHistory() }
                    dismiss { chat.dismissHistory() }
                }
            }
        }
    }

    /// The height of a row, which is also that of what can be tapped in it.
    private static let height: CGFloat = 32

    private func row(_ severity: Severity, _ text: LocalizedStringKey, @ViewBuilder actions: () -> some View) -> some View {
        let accent: KeyPath<ThemeColors, UInt32> = switch severity {
        case .progress: \.muted
        case .warning: \.yellow
        case .error: \.red
        }
        // Opaque, as it covers messages.
        let background = preferences.values.color { mixColors(color: $0.background, other: $0[keyPath: accent], share: 0.18) }
        return HStack(spacing: 8) {
            Circle().fill(Color(preferences.values.color { $0[keyPath: accent] })).frame(width: 8, height: 8)
            Text(text).lineLimit(2).frame(maxWidth: .infinity, alignment: .leading)
            actions()
        }
        .font(.caption)
        .padding(.leading, 10)
        .padding(.trailing, 4)
        .frame(minHeight: Self.height)
        .background(Color(background), in: .rect(cornerRadius: 8))
        // As one: with the keyboard, the text would get ahead of the rest.
        .geometryGroup()
        .padding(.horizontal, 12)
        .padding(.bottom, 6)
    }

    private func button(_ title: LocalizedStringKey, run: @escaping () -> Void) -> some View {
        Button(action: run) {
            Text(title)
                .fontWeight(.medium)
                .padding(.horizontal, 11)
                .frame(minHeight: 22)
                .background(Color(preferences.values.color(\.secondary)), in: .capsule)
                .frame(minHeight: Self.height)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
    }

    private func dismiss(run: @escaping () -> Void) -> some View {
        Button(action: run) {
            Image(systemName: "xmark")
                .frame(width: Self.height, height: Self.height)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Dismiss")
    }
}
