import SwiftUI

/// The messages of a thread that the chat has: the one that started it, and the
/// replies.
struct MessageThread: Identifiable, Equatable {
    /// The id of the message that started it.
    let id: String
    private(set) var rows: [Row] = []

    /// Takes them from the rows of the chat. Those that were dropped there since
    /// then stay.
    mutating func update(from all: [LaidRow]) {
        let found = all.map(\.row).filter { $0.id == id || $0.reply?.thread == id }
        let keys = Set(found.map(\.key))
        let new = rows.filter { !keys.contains($0.key) } + found
        if rows != new { rows = new }
    }

    /// Those of blocked users go.
    mutating func remove(_ keys: Set<UInt64>) {
        if rows.contains(where: { keys.contains($0.key) }) { rows.removeAll { keys.contains($0.key) } }
    }
}

struct ThreadView: View {
    let chat: Chat
    let thread: MessageThread
    @State private var moderated: ModeratedMessage?
    @State private var previews = 0
    @ObservedObject private var preferences = PreferencesModel.shared
    @Environment(\.dynamicTypeSize) private var textSize

    private var look: Look {
        // Follows the text size of the phone, too.
        _ = textSize
        return .scaled(preferences.values)
    }

    private var actions: ThreadActions {
        ThreadActions(chat: chat) { run in
            chat.afterThread = run
            chat.thread = nil
        } moderate: {
            moderated = $0
        }
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(Array(thread.rows.enumerated()), id: \.element.key) { index, row in
                        MessageRow(
                            row: row, look: look, background: nil, odd: index % 2 == 1, thread: actions,
                            previews: previews)
                    }
                }
                .padding(.vertical, 6)
                .background(Color(preferences.values.color(\.background)))
                .clipShape(.rect(cornerRadius: 10))
                .padding(10)
            }
            .navigationTitle("Thread")
            .navigationBarTitleDisplayMode(.inline)
        }
        .sheetColors()
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        .sheet(item: $moderated) { ModerationView(message: $0, chat: chat) }
        // Its rows are laid out here, not by the layouter of the chat.
        .onReceive(NotificationCenter.default.publisher(for: Previews.changed).receive(on: DispatchQueue.main)) { _ in
            previews += 1
        }
    }
}
