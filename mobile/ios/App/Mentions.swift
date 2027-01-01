import SwiftUI

/// A message that mentions the user, in one of the open channels.
struct Mention: Identifiable {
    struct ID: Hashable {
        let channel: String
        /// Only unique in its channel.
        let key: UInt64
    }

    let chat: Chat
    let row: Row
    var id: ID { ID(channel: chat.id, key: row.key) }
}

/// The recent messages of all tabs that mention the user, newest first.
struct MentionsView: View {
    let tabs: Tabs
    /// Told the one that was tapped, to reply to it.
    let pick: (Mention) -> Void
    /// `nil` until they were looked for.
    @State private var mentions: [Mention]?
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
                    ForEach(mentions ?? []) { mention in
                        button(mention)
                        if mention.id != mentions?.last?.id {
                            Color(preferences.values.color(\.separator)).frame(height: 1).padding(.horizontal, 10)
                        }
                    }
                }
                .background(Color(preferences.values.color(\.field)), in: .rect(cornerRadius: 10))
                .padding(10)
            }
            .overlay {
                if mentions?.isEmpty == true { ContentUnavailableView("No recent mentions", systemImage: "at") }
            }
            .navigationTitle("Mentions")
            .navigationBarTitleDisplayMode(.inline)
        }
        .sheetColors()
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        // More may come while it is open.
        .task {
            while !Task.isCancelled {
                await find()
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }

    private func button(_ mention: Mention) -> some View {
        Button { pick(mention) } label: {
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: "#\(mention.chat.id)")
                    .font(.caption)
                    .foregroundStyle(Color(preferences.values.color(\.muted)))
                    .padding(.horizontal, 4)
                // The whole of it is tapped, not its links.
                MessageRow(row: mention.row, look: look, background: \.field)
                    .allowsHitTesting(false)
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 8)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: "#\(mention.chat.id), \(mention.row.name): \(mention.row.text)"))
        .accessibilityAddTraits(.isButton)
        .accessibilityAction { pick(mention) }
    }

    private func find() async {
        var found: [Mention] = []
        for chat in tabs.chats {
            found += await chat.mentions().map { Mention(chat: chat, row: $0) }
        }
        found.sort { $0.row.time > $1.row.time }
        if mentions?.map(\.id) != found.map(\.id) || mentions?.map(\.row) != found.map(\.row) { mentions = found }
    }
}
