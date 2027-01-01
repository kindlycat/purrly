import SwiftUI

/// An open channel. Keeps its rows also while another one is shown.
@MainActor
final class Chat: ObservableObject, Identifiable {
    nonisolated let id: String
    @Published private(set) var connection = Connection.connecting
    @Published private(set) var history = History.loading
    /// What is shown over the top, unless the user hid it.
    @Published private(set) var cards = Cards(pin: nil, prediction: nil, poll: nil)
    /// The ids of those that are shown in full.
    @Published var expandedCards: Set<String> = []
    /// How far they reach over the messages, while they are not.
    var topSpace: CGFloat = 0 {
        didSet { if topSpace != oldValue { list?.leaveTopSpace() } }
    }
    /// Whether the newest message is out of view.
    var scrolledUp = false {
        didSet {
            guard scrolledUp != oldValue else { return }
            channel.setScrolledUp(scrolledUp: scrolledUp)
            // Not at once: the list also sets it while the views are updated, and
            // after a change in between SwiftUI may miss all later ones.
            DispatchQueue.main.async { [self] in
                if offersNewest != scrolledUp { offersNewest = scrolledUp }
            }
        }
    }

    /// The same, for the button that leads back to it.
    @Published private(set) var offersNewest = false

    /// Whether somebody mentioned the user since this was last shown.
    @Published var mentioned = false

    /// Whether the user moderates the channel.
    @Published private(set) var moderates = false
    /// Why the pinned message could not be changed.
    @Published var pinProblem: ModerationError?
    /// The message that the sheet for moderators is open for.
    @Published var moderated: ModeratedMessage?
    /// The thread that is shown in a sheet.
    @Published var thread: MessageThread?
    /// What to do once that sheet is gone, as the message field would not get
    /// the keyboard before.
    var afterThread: (@MainActor () -> Void)?
    /// The page of Twitch that is shown in a sheet. Kept here, as the cards that
    /// open it may be left out while it is shown.
    @Published var page: TwitchPage?
    /// Whether the list is high enough for the cards while the user types.
    @Published var hasRoom = true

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

    func mentions() async -> [Row] { await layouter.mentions() }
    func close() { channel.close() }
    func reconnect() { channel.reconnect() }
    func retryHistory() { channel.retryHistory() }
    /// Until they fail to load again.
    func dismissHistory() { history = .loaded }
    func moderate(_ action: Moderation) async throws { try await channel.moderate(action: action) }

    func setLive(_ live: Bool) { channel.setLive(live: live) }

    func setBlocked(_ row: Row, _ blocked: Bool) async throws {
        try await channel.setBlocked(userId: row.userId, login: row.login, name: row.name, blocked: blocked)
    }

    /// Unpins the pinned message, or changes for how long it is pinned.
    func changePin(_ action: Moderation) {
        Task {
            do {
                try await moderate(action)
            } catch {
                pinProblem = error as? ModerationError ?? .Failed
            }
        }
    }

    func showThread(_ id: String) {
        var new = MessageThread(id: id)
        new.update(from: rows)
        thread = new
    }

    private func updateThread() {
        guard var new = thread else { return }
        new.update(from: rows)
        if new != thread { thread = new }
    }

    private func take(_ step: Layouter.Step) {
        switch step {
        case .connection(let new): connection = new
        case .history(let new): history = new
        case .cards(let new):
            // A result starts like a new card.
            for (old, new) in [(cards.prediction, new.prediction), (cards.poll, new.poll)] {
                if let new, new.closesAt == nil, old?.id != new.id || old?.closesAt != nil {
                    expandedCards.remove(new.id)
                }
            }
            cards = new
        case .moderates(let new): moderates = new
        case .mentioned:
            let seen = list?.window != nil && UIApplication.shared.applicationState == .active
            if !seen {
                mentioned = true
                MentionSound.play()
            }
        case .all(let all):
            rows = all
            list?.reload()
        case .update(let removed, let added, let changed, let dropped):
            thread?.remove(Set(removed.map { rows[$0].row.key }))
            defer { updateThread() }
            guard let list else {
                remove(removed)
                insert(added)
                replace(changed)
                drop(dropped)
                return
            }
            list.update(removed: removed, added: added.map(\.0), changed: changed.map(\.0), dropped: dropped) { part in
                switch part {
                case .removed: self.remove(removed)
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

    private func remove(_ removed: [Int]) {
        for index in removed.reversed() { rows.remove(at: index) }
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
    let tabs: Tabs
    let openChannel: () -> Void
    let showMentions: () -> Void
    @ObservedObject private var preferences = PreferencesModel.shared

    var body: some View {
        ChatListView(chat: chat, tabs: tabs)
            // Over the end of the chat, so that no message moves when they come
            // and go.
            .overlay(alignment: .bottom) {
                VStack(spacing: 0) {
                    if chat.offersNewest { newest }
                    StatusRows(chat: chat, draft: chat.draft)
                }
            }
            .safeAreaInset(edge: .bottom, spacing: 0) {
                Composer(draft: chat.draft, openChannel: openChannel, showMentions: showMentions) { chat.list?.scrollToEnd() }
                    .background(Color(preferences.values.color(\.background)))
            }
            .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillShowNotification)) { note in
                keepHeight(note)
            }
            .sheet(item: $chat.page) { TwitchPageView(page: $0) }
            .sheet(item: $chat.moderated) { ModerationView(message: $0, chat: chat) }
            .sheet(item: $chat.thread) {
                chat.afterThread?()
                chat.afterThread = nil
            } content: {
                ThreadView(chat: chat, thread: $0)
            }
            .alert(
                "The pinned message was not changed",
                isPresented: Binding { chat.pinProblem != nil } set: { if !$0 { chat.pinProblem = nil } },
                presenting: chat.pinProblem
            ) { problem in
                if problem == .SignedOut || problem == .NotAllowed {
                    Button("Sign in") { SignInModel.shared.start() }
                    Button("Cancel", role: .cancel) {}
                } else {
                    Button("OK", role: .cancel) {}
                }
            } message: { problem in
                Text(problem.explanation)
            }
    }

    private var newest: some View {
        let colors = preferences.values
        return Button { chat.list?.scrollToEnd() } label: {
            Label("Newest messages", systemImage: "arrow.down")
                .font(.subheadline.weight(.medium))
                .foregroundStyle(Color(colors.color(\.text)))
                .padding(.horizontal, 16)
                .frame(height: 40)
                .background(Color(colors.color(\.field)), in: .capsule)
                .overlay { Capsule().strokeBorder(Color(colors.color(\.border))) }
                .contentShape(.capsule)
        }
        // As one: with the keyboard, its text would get ahead of the rest.
        .geometryGroup()
        .shadow(color: .black.opacity(0.2), radius: 6, y: 2)
        .padding()
    }

    /// Keeps how high the keyboard is below the message field, for the emote panel.
    private func keepHeight(_ note: Notification) {
        guard chat.draft.isWriting, let screen = note.object as? UIScreen, screen.bounds.height > screen.bounds.width,
              let frame = note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect
        else { return }
        let height = screen.bounds.maxY - frame.minY
        // With a connected keyboard there is only a low bar.
        if height > 200 { UserDefaults.standard.set(height, forKey: EmotePanel.keyboardHeight) }
    }
}

private struct ChatListView: UIViewRepresentable {
    let chat: Chat
    let tabs: Tabs
    func makeUIView(context: Context) -> ChatList { .shown(for: chat, tabs) }
    func updateUIView(_ list: ChatList, context: Context) {}
}
