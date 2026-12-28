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
}

struct ThreadView: View {
    let thread: MessageThread
    @ObservedObject private var preferences = PreferencesModel.shared
    @Environment(\.dynamicTypeSize) private var textSize

    private var look: Look {
        // Follows the text size of the phone, too.
        _ = textSize
        return .sheet(preferences.values)
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(thread.rows, id: \.key) { MessageRow(row: $0, look: look, background: \.field) }
                }
                .padding(.horizontal, 6)
                .padding(.vertical, 8)
                .background(Color(preferences.values.color(\.field)), in: .rect(cornerRadius: 10))
                .padding(10)
            }
            .navigationTitle("Thread")
            .navigationBarTitleDisplayMode(.inline)
        }
        .sheetColors()
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
    }
}
