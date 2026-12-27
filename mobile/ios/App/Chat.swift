import SwiftUI

/// An open channel. Keeps its rows also while another one is shown.
@MainActor
final class Chat: ObservableObject, Identifiable {
    nonisolated let id: String
    @Published private(set) var connection = Connection.connecting
    @Published private(set) var history = History.loading
    /// Whether the newest message is out of view.
    @Published var scrolledUp = false {
        didSet { if scrolledUp != oldValue { channel.setScrolledUp(scrolledUp: scrolledUp) } }
    }

    /// Whether somebody mentioned the user since this was last shown.
    @Published var mentioned = false

    private(set) var rows: [LaidRow] = []
    /// How many rows were dropped so far.
    private var dropped = 0
    let layouter: Layouter
    /// The message being written. Stays when another channel is shown.
    let draft: Draft
    private let channel: Channel
    /// The list that shows the rows, while there is one.
    weak var list: ChatList?

    init(name: String) throws {
        layouter = Layouter()
        channel = try client.openChannel(name: name, listener: layouter)
        draft = Draft(channel)
        id = channel.login()
        layouter.deliver = { [weak self] step in self?.take(step) }
    }

    func close() { channel.close() }
    func reconnect() { channel.reconnect() }
    func retryHistory() { channel.retryHistory() }

    private func take(_ step: Layouter.Step) {
        switch step {
        case .connection(let new): connection = new
        case .history(let new): history = new
        case .mentioned:
            let seen = list?.window != nil && UIApplication.shared.applicationState == .active
            if !seen {
                mentioned = true
                MentionSound.play()
            }
        case .all(let all):
            rows = all
            list?.reload()
        case .update(let added, let changed, let dropped):
            guard let list else {
                insert(added)
                replace(changed)
                drop(dropped)
                return
            }
            list.update(added: added.map(\.0), changed: changed.map(\.0), dropped: dropped) { part in
                switch part {
                case .added: self.insert(added)
                case .changed: self.replace(changed)
                case .dropped: self.drop(dropped)
                }
            }
        }
    }

    /// Whether the row has the other background, if they alternate. Does not
    /// change when older rows are dropped.
    func isOdd(_ index: Int) -> Bool { (index + dropped) % 2 == 1 }

    private func drop(_ count: Int) {
        rows.removeFirst(count)
        dropped += count
    }

    private func insert(_ added: [(Int, LaidRow)]) {
        for (index, row) in added { rows.insert(row, at: index) }
    }

    private func replace(_ changed: [(Int, LaidRow)]) {
        for (index, row) in changed { rows[index] = row }
    }
}

struct ChatView: View {
    @ObservedObject var chat: Chat
    @ObservedObject private var preferences = PreferencesModel.shared
    @State private var keyboard = false
    /// Changes when the phone is turned, and with it the room below.
    @Environment(\.verticalSizeClass) private var height

    /// How far the message field reaches into the room that the system keeps free
    /// at the bottom: to just above the line for the home gesture.
    private var lowered: CGFloat {
        _ = height
        let scene = UIApplication.shared.connectedScenes.first as? UIWindowScene
        return keyboard ? 0 : max(0, (scene?.keyWindow?.safeAreaInsets.bottom ?? 0) - 10)
    }

    var body: some View {
        ChatListView(chat: chat)
            .overlay(alignment: .bottom) {
                if chat.scrolledUp {
                    Button("Newest messages", systemImage: "arrow.down") { chat.list?.scrollToEnd() }
                        .buttonStyle(.borderedProminent)
                        .buttonBorderShape(.capsule)
                        .padding()
                }
            }
            .safeAreaInset(edge: .bottom, spacing: 0) {
                VStack(spacing: 0) {
                    status
                    Composer(draft: chat.draft) { chat.list?.scrollToEnd() }
                }
                .padding(.bottom, -lowered)
                .background(Color(preferences.values.color(\.bar)))
            }
            .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillShowNotification)) { _ in
                keyboard = true
            }
            .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillHideNotification)) { _ in
                keyboard = false
            }
    }

    @ViewBuilder private var status: some View {
        switch (chat.connection, chat.history) {
        case (.disconnected, _):
            notice("No connection to the chat", action: "Retry") { chat.reconnect() }
        case (_, .failed):
            notice("Earlier messages could not be loaded", action: "Retry") { chat.retryHistory() }
        case (.connecting, _):
            notice("Connecting…")
        default: EmptyView()
        }
    }

    private func notice(_ text: LocalizedStringKey, action: LocalizedStringKey? = nil, run: @escaping () -> Void = {}) -> some View {
        HStack {
            Text(text)
            Spacer()
            if let action { Button(action, action: run) }
        }
        .font(.footnote)
        .padding(.horizontal, 12)
        .frame(minHeight: 44)
    }
}

private struct ChatListView: UIViewRepresentable {
    let chat: Chat
    func makeUIView(context: Context) -> ChatList { ChatList(chat: chat) }
    func updateUIView(_ list: ChatList, context: Context) {}
}
