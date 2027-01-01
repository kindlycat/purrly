import SwiftUI

/// What the user hid. It stays hidden until the app is started again, also when
/// the channel is closed and opened.
@MainActor
private final class HiddenCards: ObservableObject {
    static let shared = HiddenCards()
    @Published private var pins: Set<String> = []
    @Published private var rounds: Set<String> = []
    @Published private var results: Set<String> = []

    func has(_ pin: Pin) -> Bool { pins.contains(pin.row.id) }
    func hide(_ pin: Pin) { pins.insert(pin.row.id) }

    /// The result is shown even if the rest was hidden before.
    func has(_ round: Round) -> Bool { (round.isOver ? results : rounds).contains(round.id) }
    func hide(_ round: Round) {
        if round.isOver { results.insert(round.id) } else { rounds.insert(round.id) }
    }
}

private extension Round {
    var isOver: Bool { closesAt == nil }
    var end: Date? { shownUntil.map(Date.init(unixMilliseconds:)) }
}

private extension Date {
    init(unixMilliseconds time: UInt64) { self.init(timeIntervalSince1970: Double(time) / 1000) }
}

/// The cards as the list of messages holds them, so that they move with it.
struct ListCards: View {
    @ObservedObject var chat: Chat
    @ObservedObject private var keyboard = Keyboard.shared
    @ObservedObject private var preferences = PreferencesModel.shared

    var body: some View {
        let colors = preferences.values
        // With the keyboard and the stream, or on a phone held sideways, they
        // would cover all messages.
        Group {
            if keyboard.height == 0 || chat.hasRoom {
                TopCards(chat: chat)
            } else {
                Color.clear.frame(height: 0).onAppear { chat.topSpace = 0 }
            }
        }
        // Not passed on from the views around the list.
        .foregroundStyle(Color(colors.color(\.text)))
        .tint(Color(colors.color(\.link)))
    }
}

/// The cards over the top of the chat: the prediction, the poll and the pinned
/// message. They cover messages, so that these do not move.
struct TopCards: View {
    @ObservedObject var chat: Chat
    @ObservedObject private var hidden = HiddenCards.shared
    /// Changes when the time of a card is over.
    @State private var now = Date.now

    private enum Kind { case prediction, poll }

    var body: some View {
        let prediction = shown(chat.cards.prediction), poll = shown(chat.cards.poll)
        let pin = chat.cards.pin.flatMap { hidden.has($0) ? nil : $0 }
        let ids = [prediction?.id, poll?.id, pin?.row.id].compactMap { $0 }
        let expanded = !chat.expandedCards.isDisjoint(with: ids)
        VStack(spacing: 4) {
            if let prediction { card(prediction, .prediction) }
            if let poll { card(poll, .poll) }
            if let pin {
                PinCard(
                    pin: pin, expanded: isExpanded(pin.row.id),
                    change: chat.moderates ? { chat.changePin($0) } : nil
                ) { hidden.hide(pin) }
            }
        }
        .padding(.horizontal, 6)
        .padding(.top, ids.isEmpty ? 0 : 4)
        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height in
            // Those shown in full cover messages, so that nothing moves.
            if !expanded { chat.topSpace = height }
        }
        // Without the cards nothing may be left, also if one was shown in full.
        .onChange(of: ids.isEmpty, initial: true) { if ids.isEmpty { chat.topSpace = 0 } }
        .task(id: [chat.cards.prediction?.end, chat.cards.poll?.end]) {
            now = .now
            let ends = [chat.cards.prediction?.end, chat.cards.poll?.end].compactMap { $0 }.sorted()
            for end in ends {
                // A little later, so that it is over by then.
                do { try await Task.sleep(for: .seconds(max(0, end.timeIntervalSinceNow) + 0.05)) } catch { return }
                now = .now
            }
        }
    }

    private func shown(_ round: Round?) -> Round? {
        guard let round, !hidden.has(round) else { return nil }
        return round.end.map { $0 > now } ?? true ? round : nil
    }

    private func isExpanded(_ id: String) -> Binding<Bool> {
        Binding { chat.expandedCards.contains(id) } set: {
            if $0 { chat.expandedCards.insert(id) } else { chat.expandedCards.remove(id) }
        }
    }

    private func card(_ round: Round, _ kind: Kind) -> some View {
        RoundCard(
            round: round, isPoll: kind == .poll, expanded: isExpanded(round.id),
            takePart: { chat.page = .chat(chat.id) }, hide: { hidden.hide(round) })
    }
}

/// The look of a card, with a line at its top that says what it is.
private struct Card<Label: View, Buttons: View, Content: View>: View {
    let symbol: String
    /// It is one that appears by itself.
    var isNotice = false
    @ViewBuilder let label: Label
    @ViewBuilder let buttons: Buttons
    @ViewBuilder let content: Content
    @ObservedObject private var preferences = PreferencesModel.shared

    private var radius: CGFloat { isNotice ? 12 : 8 }

    var body: some View {
        let colors = preferences.values
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 0) {
                HStack(spacing: 5) {
                    Image(systemName: symbol).accessibilityHidden(true)
                    label.lineLimit(1)
                }
                .font(.caption)
                .foregroundStyle(Color(colors.color(\.muted)))
                .frame(maxWidth: .infinity, alignment: .leading)
                buttons
            }
            .frame(minHeight: 36)
            content
        }
        .padding(.leading, 10)
        .padding(.trailing, 2)
        .padding(.bottom, 8)
        .background {
            // The shadow of the card only: on all of it, what is in it would cast
            // its own onto it, the message as a box of another color.
            RoundedRectangle(cornerRadius: radius)
                .fill(Color(colors.color(isNotice ? \.notice : \.field)))
                .shadow(color: .black.opacity(0.15), radius: 4, y: 1)
        }
        .overlay {
            if isNotice { RoundedRectangle(cornerRadius: radius).strokeBorder(Color(colors.color(\.noticeBorder))) }
        }
        // Taps beside the buttons do not reach the messages below.
        .contentShape(.rect(cornerRadius: radius))
        .onTapGesture {}
    }
}

private struct CardButton: View {
    let symbol: String
    let label: LocalizedStringKey
    let run: () -> Void

    var body: some View {
        Button(action: run) {
            Image(systemName: symbol)
                .font(.footnote.weight(.semibold))
                .frame(width: 40, height: 36)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
    }
}

private struct ExpandButton: View {
    @Binding var expanded: Bool

    var body: some View {
        CardButton(symbol: expanded ? "chevron.up" : "chevron.down", label: expanded ? "Collapse" : "Expand") {
            expanded.toggle()
        }
    }
}

/// Scrolls what is higher than `height`.
private struct Scrolled<Content: View>: View {
    let height: CGFloat
    @ViewBuilder let content: Content
    @State private var needed: CGFloat = 0

    var body: some View {
        ScrollView {
            content.onGeometryChange(for: CGFloat.self) { $0.size.height } action: { needed = $0 }
        }
        .scrollBounceBehavior(.basedOnSize)
        .frame(height: min(needed, height))
    }
}

/// A prediction or a poll: the question, and when expanded the options.
private struct RoundCard: View {
    let round: Round
    let isPoll: Bool
    @Binding var expanded: Bool
    let takePart: () -> Void
    let hide: () -> Void

    var body: some View {
        Card(symbol: isPoll ? "chart.bar.fill" : "trophy.fill", isNotice: true) {
            state
        } buttons: {
            if !round.isOver {
                CardButton(
                    symbol: "arrow.up.forward.square", label: isPoll ? "Vote on Twitch" : "Bet on Twitch", run: takePart)
            }
            ExpandButton(expanded: $expanded)
            CardButton(symbol: "xmark", label: round.isOver ? "Hide" : "Hide until the result", run: hide)
        } content: {
            VStack(alignment: .leading, spacing: 6) {
                Text(verbatim: round.title)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(expanded ? nil : 1)
                if expanded {
                    Scrolled(height: 190) {
                        VStack(spacing: 4) {
                            let total = round.options.reduce(0) { $0 + Double($1.amount) }
                            ForEach(Array(round.options.enumerated()), id: \.offset) { _, option in
                                OptionRow(
                                    option: option, share: total > 0 ? Double(option.amount) / total : 0,
                                    lost: round.isOver && !option.won)
                            }
                        }
                    }
                }
            }
            .padding(.trailing, 8)
        }
    }

    /// Says how long viewers can take part, or what won.
    private var state: Text {
        if let closes = round.closesAt {
            let now = Date.now
            let left = Text(timerInterval: now...max(now, Date(unixMilliseconds: closes)), countsDown: true)
                .monospacedDigit()
            return isPoll ? Text("Poll · closes in \(left)") : Text("Prediction · closes in \(left)")
        }
        let winners = round.options.filter(\.won)
        switch (winners.first, winners.count) {
        case (let winner?, 1): return isPoll ? Text("Poll · \(winner.title) won") : Text("Prediction · \(winner.title) won")
        case (nil, _): return isPoll ? Text("Poll · no votes") : Text("Prediction · result")
        default: return Text("Poll · tie")
        }
    }
}

/// An option over a bar as long as its share.
private struct OptionRow: View {
    let option: RoundOption
    let share: Double
    let lost: Bool
    @ObservedObject private var preferences = PreferencesModel.shared

    var body: some View {
        let colors = preferences.values
        HStack(spacing: 6) {
            if option.won { Image(systemName: "checkmark").accessibilityLabel("Won") }
            Text(verbatim: option.title).lineLimit(2).frame(maxWidth: .infinity, alignment: .leading)
            details.foregroundStyle(Color(colors.color(\.muted))).lineLimit(1)
            Text(share, format: .percent.precision(.fractionLength(0))).monospacedDigit()
        }
        .font(.caption.weight(option.won ? .semibold : .regular))
        .padding(.horizontal, 8)
        .padding(.vertical, 5)
        .background {
            GeometryReader { room in
                Color(colors.color(option.pink ? \.purple : \.blue)).opacity(0.35).frame(width: room.size.width * share)
            }
        }
        .background(Color(colors.color(\.noticeControl)))
        .clipShape(.rect(cornerRadius: 6))
        .opacity(lost ? 0.6 : 1)
        .accessibilityElement(children: .combine)
    }

    private var details: Text {
        let amount = option.amount.formatted(.number.notation(.compactName))
        guard let viewers = option.viewers else { return option.amount == 1 ? Text("1 vote") : Text("\(amount) votes") }
        let people = viewers.formatted(.number.notation(.compactName))
        return viewers == 1 ? Text("\(amount) points · 1 viewer") : Text("\(amount) points · \(people) viewers")
    }
}

/// What a moderator can do about the pinned message.
private struct PinMenu: View {
    let pin: Pin
    let change: (Moderation) -> Void

    /// The times that can be chosen, in minutes.
    private static let times: [UInt64] = [1, 5, 10, 15, 20, 30]

    var body: some View {
        Menu {
            Section {
                Menu("Unpin after", systemImage: "clock") {
                    ForEach(Self.times, id: \.self) { minutes in
                        Button("\(minutes) min") { after(minutes * 60) }
                    }
                    Button("When the stream ends") { after(nil) }
                }
                Button("Unpin for everyone", systemImage: "pin.slash", role: .destructive) {
                    change(.unpin(message: pin.row.id))
                }
            } header: {
                now
            }
        } label: {
            Image(systemName: "shield")
                .font(.footnote.weight(.semibold))
                .frame(width: 40, height: 36)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Moderate the pinned message")
    }

    /// When it is unpinned as things are.
    private var now: Text {
        guard let end = pin.endsAt else { return Text("Pinned until the stream ends") }
        return Text("Unpins at \(Date(unixMilliseconds: end).formatted(date: .omitted, time: .shortened))")
    }

    private func after(_ secs: UInt64?) {
        change(.pinDuration(message: pin.row.id, secs: secs))
    }
}

/// The pinned message. Until expanded it is a single line.
private struct PinCard: View {
    let pin: Pin
    @Binding var expanded: Bool
    /// For moderators, to unpin it now or later.
    let change: ((Moderation) -> Void)?
    let hide: () -> Void
    @State private var isCut = false
    @ObservedObject private var preferences = PreferencesModel.shared
    @Environment(\.dynamicTypeSize) private var textSize

    private var look: Look {
        // Links have no previews here.
        var values = preferences.values
        (values.previewsImages, values.previewsClips, values.compact) = (false, false, true)
        (values.lines, values.time) = (false, .off)
        // Follows the text size of the phone, too.
        _ = textSize
        return Look(
            preferences: values, fontSize: UIFontMetrics(forTextStyle: .subheadline).scaledValue(for: values.fontSize))
    }

    var body: some View {
        Card(symbol: "pin.fill") {
            pin.by.isEmpty ? Text("Pinned") : Text("Pinned by \(pin.by)")
        } buttons: {
            if let change { PinMenu(pin: pin, change: change) }
            // Nothing to expand if all of it is shown.
            if expanded || isCut { ExpandButton(expanded: $expanded) }
            CardButton(symbol: "xmark", label: "Hide", run: hide)
        } content: {
            Group {
                if expanded {
                    Scrolled(height: 150) { MessageRow(row: pin.row, look: look, background: \.field) }
                } else {
                    MessageRow(row: pin.row, look: look, background: \.field, lines: 1, isCut: $isCut)
                }
            }
            // The row has some room at its sides itself.
            .padding(.leading, -4)
            .padding(.trailing, 4)
        }
    }
}
