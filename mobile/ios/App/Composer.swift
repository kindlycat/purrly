import Combine
import SwiftUI

/// How high the keyboard is, from the bottom of the screen: 0 without it.
@MainActor
final class Keyboard: ObservableObject {
    static let shared = Keyboard()
    @Published private(set) var height: CGFloat = 0
    private var observers: Set<AnyCancellable> = []

    private init() {
        // It may leave with only the second when the phone is turned.
        for name in [UIResponder.keyboardWillChangeFrameNotification, UIResponder.keyboardDidChangeFrameNotification] {
            NotificationCenter.default.publisher(for: name).sink { [weak self] note in
                MainActor.assumeIsolated { self?.move(note) }
            }.store(in: &observers)
        }
    }

    private func move(_ note: Notification) {
        guard let screen = note.object as? UIScreen,
              let frame = note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect
        else { return }
        // A floating one is not at the bottom, and lies over the views.
        let new = frame.maxY < screen.bounds.maxY ? 0 : max(0, screen.bounds.maxY - frame.minY)
        guard new != height else { return }
        let duration = note.userInfo?[UIResponder.keyboardAnimationDurationUserInfoKey] as? Double ?? 0
        // The curve of the keyboard.
        let animation = Animation.interpolatingSpring(mass: 3, stiffness: 1000, damping: 500)
        withAnimation(duration > 0 ? animation : nil) { height = new }
    }
}

/// A message being written in a channel.
@MainActor
final class Draft: ObservableObject {
    /// As it is sent, with the names of emotes.
    @Published private(set) var text = ""
    @Published private(set) var suggestions: [Suggestion] = []
    @Published private(set) var replyTo: Row?
    @Published private(set) var problem: LocalizedStringKey?
    @Published private(set) var sending = false
    /// How many messages were sent, after which the recent emotes may differ.
    @Published private(set) var sentCount = 0
    /// Whether the emote panel is open.
    @Published var showsEmotes = false
    /// Whether the search field of that panel has the keyboard.
    @Published var searchesEmotes = false {
        didSet { if searchesEmotes { closing?.cancel() } }
    }
    /// Closes the panel once the keyboard covers it.
    private var closing: Task<Void, Never>?
    /// The field it is written in, while there is one.
    fileprivate weak var field: UITextView?
    /// As it is in the field, with the pictures of emotes.
    fileprivate private(set) var written = NSAttributedString()
    private let channel: Channel
    /// What the suggestions were asked for, and how much of it they replace.
    private var asked = ""
    private var replaces = 0
    /// Emotes that are to be shown, as they are written, until their pictures are there.
    private var awaited: Set<String> = []
    private var loaded: AnyCancellable?
    /// The text whose mentions were last coloured.
    private var colored: String?
    private var preferences: AnyCancellable?

    /// Of the channel it is written in.
    var login: String { channel.login() }

    init(_ channel: Channel) {
        self.channel = channel
        loaded = NotificationCenter.default.publisher(for: Pictures.loaded).sink { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, !self.awaited.isEmpty else { return }
                Task { await self.showEmotes() }
            }
        }
        // Told before it has changed, so not at once.
        preferences = PreferencesModel.shared.$values.dropFirst().receive(on: DispatchQueue.main).sink { [weak self] _ in
            MainActor.assumeIsolated { self?.colorMentions() }
        }
    }

    var isEmpty: Bool { text.allSatisfy(\.isWhitespace) }

    func dismissProblem() { problem = nil }

    func reply(to row: Row?) {
        replyTo = row
        problem = nil
        if row != nil { field?.becomeFirstResponder() }
    }

    /// Writes `@name` where the cursor is. Does not open the keyboard.
    func mention(_ name: String) {
        guard let field else { return }
        field.unmarkText()
        let text = field.text as NSString, cursor = field.selectedRange
        let isSpace = { (at: Int) in [9, 10, 32].contains(text.character(at: at)) }
        let before = cursor.location == 0 || isSpace(cursor.location - 1) ? "" : " "
        let after = cursor.upperBound < text.length && isSpace(cursor.upperBound) ? "" : " "
        let new = NSAttributedString(string: before + "@" + name + after)
        var change = Change(field)
        change.replace(cursor, with: new)
        change.apply(to: field)
        field.selectedRange = NSRange(location: cursor.location + new.length, length: 0)
        edited()
    }

    /// The text in the field or its cursor changed.
    fileprivate func edited() {
        guard let field else { return }
        written = field.attributedText
        // Emotes may have moved.
        field.setNeedsLayout()
        let plain = Plain(written).text
        if text != plain {
            text = plain
            problem = nil
        }
        if field.markedTextRange == nil, colored != text { colorMentions() }
        // Not amid a character that is being composed from several keys.
        let selected = field.selectedRange
        let complete = selected.length == 0 && field.markedTextRange == nil
        let before = complete ? written.wordsBefore(selected.location) : ""
        if field.markedTextRange == nil { Task { await showEmotes() } }
        guard before != asked else { return }
        asked = before
        Task {
            let found = before.isEmpty ? Suggestions(replaces: 0, found: []) : await channel.suggestions(text: before)
            guard asked == before else { return }
            replaces = Int(found.replaces)
            if suggestions != found.found { suggestions = found.found }
        }
    }

    func complete(_ suggestion: Suggestion) {
        guard let field, field.selectedRange.location >= replaces else { return }
        let end = field.selectedRange.location
        var change = Change(field)
        // In the middle of a message there may be a space already.
        let spaced = end < change.text.length && (change.text.string as NSString).character(at: end) == 32
        let new = NSMutableAttributedString(attributedString: written(suggestion.text, image: suggestion.image))
        if !spaced { new.append(NSAttributedString(string: " ")) }
        change.replace(NSRange(location: end - replaces, length: replaces), with: new)
        if spaced { change.moveCursor(by: 1) }
        change.apply(to: field)
        suggestions = []
        edited()
    }

    func emotes() async -> [EmoteGroup] { await channel.emotes() }

    /// Whether the message field has the keyboard.
    var isWriting: Bool { field?.isFirstResponder == true }

    /// Closes the emote panel for the keyboard, or the other way round.
    func toggleEmotes() {
        if showsEmotes {
            // This closes the panel.
            field?.becomeFirstResponder()
        } else {
            closing?.cancel()
            showsEmotes = true
            // At once: the panel is where the keyboard was, which would slide
            // away over it.
            UIView.performWithoutAnimation { _ = field?.resignFirstResponder() }
        }
    }

    func closeEmotes() {
        closing?.cancel()
        showsEmotes = false
        searchesEmotes = false
    }

    /// The message field got the keyboard, which slides in over the panel. That
    /// stays until then, so that the message field does not move.
    fileprivate func coverEmotes() {
        guard showsEmotes else { return }
        closing?.cancel()
        closing = Task {
            try? await Task.sleep(for: .seconds(0.5))
            if !Task.isCancelled { showsEmotes = false }
        }
    }

    /// Writes an emote or emoji from the panel where the cursor is.
    func insert(_ emote: PanelEmote) {
        guard let field else { return }
        field.unmarkText()
        let selected = field.selectedRange
        var change = Change(field)
        let new = NSMutableAttributedString(attributedString: written(emote.text, image: emote.image))
        if emote.image != nil {
            let text = change.text.string as NSString
            if selected.location > 0, ![9, 10, 32].contains(text.character(at: selected.location - 1)) {
                new.insert(NSAttributedString(string: " "), at: 0)
            }
            new.append(NSAttributedString(string: " "))
        }
        change.replace(selected, with: new)
        change.apply(to: field)
        field.selectedRange = NSRange(location: selected.location + new.length, length: 0)
        edited()
    }

    /// An emote as it is in the field: its picture, or until that is there its
    /// first frame, as shown where it was chosen. Its name if there is neither.
    private func written(_ text: String, image: String?) -> NSAttributedString {
        guard let url = image else { return NSAttributedString(string: text) }
        let whole = Pictures.shared.picture(url)
        guard let picture = whole ?? Stills.shared.still(url).map({ Picture(still: $0) })
        else { return NSAttributedString(string: text) }
        let first = picture.frames[0]
        let part = EmoteRoom.Part(
            url: url, effects: 0, picture: picture, ratio: CGFloat(first.width) / CGFloat(max(1, first.height)))
        return NSAttributedString(attachment: EmoteRoom([text], [part], standsIn: whole == nil))
    }

    /// Shows the mentions in the colours of the users, if that is wanted.
    fileprivate func colorMentions() {
        guard let field else { return }
        let asked = Plain(field.attributedText).text
        colored = asked
        Task {
            let wanted = PreferencesModel.shared.values.colorsMentions && asked.contains("@")
            let found = wanted ? await channel.mentionsIn(text: asked) : []
            guard field.markedTextRange == nil else { return colored = nil }
            let plain = Plain(field.attributedText)
            // Otherwise it is asked again for the new text.
            guard plain.text == asked else { return }
            let preferences = PreferencesModel.shared.values
            // In place, which leaves the cursor and what can be undone alone.
            let storage = field.textStorage
            storage.beginEditing()
            storage.addAttribute(
                .foregroundColor, value: preferences.color(\.text), range: NSRange(location: 0, length: storage.length))
            for mention in found {
                let whole = NSRange(location: Int(mention.start), length: Int(mention.length))
                guard let range = plain.inField(whole) else { continue }
                storage.addAttribute(
                    .foregroundColor, value: preferences.nameColor(mention.color, on: \.field), range: range)
            }
            storage.endEditing()
            field.typingAttributes = MessageField.look
            written = field.attributedText
        }
    }

    /// Shows all emotes in the text as pictures, also what may still be
    /// written.
    fileprivate func showAllEmotes() {
        Task { await showEmotes(all: true) }
    }

    /// Shows the emotes that were written as pictures, once there is something
    /// after them, together with their codes and what is drawn over them. Those
    /// without a picture yet follow when it is there.
    private func showEmotes(all: Bool = false) async {
        guard let field, field.markedTextRange == nil else { return }
        let asked = Plain(field.attributedText).text
        let found = await channel.emotesIn(text: asked)
        guard field.markedTextRange == nil else { return }
        // Taken again: some may have become pictures in the meantime.
        let plain = Plain(field.attributedText)
        guard plain.text == asked else { return await showEmotes(all: all) }
        let cursor = field.selectedRange, length = field.attributedText.length
        let waited = awaited
        awaited = []
        var change = Change(field)
        // From the end, so that the places of the others stay right.
        for emote in found.reversed() {
            let whole = NSRange(location: Int(emote.start), length: Int(emote.length))
            guard let range = plain.inField(whole) else { continue }
            let text = (plain.text as NSString).substring(with: whole)
            let words = text.split(whereSeparator: \.isWhitespace).map(String.init)
            let standsIn = (range.lowerBound..<range.upperBound).contains { change.room($0)?.standsIn == true }
            if !standsIn, range.length == 1, let room = change.room(range.location), room.words == words,
               room.parts.map(\.look) == emote.images.map({ .init(url: $0.url, effects: $0.effects) }) {
                continue
            }
            let writing = cursor.location <= range.upperBound && range.lowerBound <= cursor.upperBound
            guard all || standsIn || waited.contains(text) || (range.upperBound < length && !writing) else { continue }
            var parts: [EmoteRoom.Part] = [], missing = false
            for image in emote.images {
                if let picture = Pictures.shared.picture(image.url, effects: image.effects) {
                    let ratio = image.height > 0 ? CGFloat(image.width) / CGFloat(image.height) : 1
                    parts.append(.init(url: image.url, effects: image.effects, picture: picture, ratio: ratio))
                } else if Pictures.shared.isMissing(image.url, effects: image.effects) {
                    missing = true
                }
            }
            if parts.count == emote.images.count {
                change.replace(range, with: NSAttributedString(attachment: EmoteRoom(words, parts)))
            } else if !missing {
                awaited.insert(text)
            }
        }
        guard change.changed else { return }
        change.apply(to: field)
        suggestions = []
        edited()
    }

    /// Sends the text of another message at once. What is in the field stays there.
    /// Returns whether it was sent.
    func send(copy text: String) async -> Bool {
        guard !sending else { return false }
        sending = true
        defer { sending = false }
        do {
            try await channel.send(text: text, replyTo: nil)
        } catch {
            problem = explain(error)
            return false
        }
        problem = nil
        sentCount += 1
        return true
    }

    /// Whether it was sent. If not, it stays in the field.
    func send() async -> Bool {
        guard !isEmpty, !sending else { return false }
        sending = true
        defer { sending = false }
        let sent = (text: text, replyTo: replyTo)
        do {
            try await channel.send(text: sent.text, replyTo: sent.replyTo?.id)
        } catch {
            problem = explain(error)
            return false
        }
        problem = nil
        sentCount += 1
        // Unless something else was written in the meantime.
        if text == sent.text {
            written = NSAttributedString()
            if let field {
                field.attributedText = written
                field.typingAttributes = MessageField.look
            } else {
                text = ""
            }
            edited()
        }
        if replyTo?.key == sent.replyTo?.key { replyTo = nil }
        return true
    }

    private func explain(_ error: Error) -> LocalizedStringKey {
        switch error as? SendError {
        case .SignedOut: "You are not signed in."
        case .TooLong(let by): "Too long by \(Int(by)) characters."
        case .Command: "Commands do not work in the app yet."
        case .ReplyToDeleted: "The message you reply to was deleted."
        default: "There is no connection to the chat."
        }
    }
}

/// Where messages are written.
struct Composer: View {
    @ObservedObject var draft: Draft
    let openChannel: () -> Void
    let showMentions: () -> Void
    let sent: () -> Void
    @Environment(\.verticalSizeClass) private var height
    @Environment(\.wideSide) private var wideSide
    @Environment(\.bottomRoom) private var below
    @ObservedObject private var keyboard = Keyboard.shared
    @ObservedObject private var account = AccountModel.shared
    @ObservedObject private var signIn = SignInModel.shared
    @ObservedObject private var preferences = PreferencesModel.shared

    /// Whether nothing is below it, so that it is between the round corners of the
    /// screen.
    private var atBottom: Bool { keyboard.height == 0 && below > 0 }

    /// What is kept free below it.
    private var room: CGFloat {
        // The keyboard may lie over the emote panel, which is as high: nothing
        // moves while one takes the place of the other. Not over its own search
        // field, and not sideways, where the panel is lower.
        let covers = draft.showsEmotes && !draft.searchesEmotes && height != .compact
        // Without it, the message field reaches to just above the line for the
        // home gesture.
        return keyboard.height > 0 && !covers ? keyboard.height - below : -max(0, below - 10)
    }

    var body: some View {
        let signedIn = if case .signedIn = account.state { true } else { false }
        let showsEmotes = signedIn && draft.showsEmotes
        let belowSuggestions = signedIn && !draft.suggestions.isEmpty && draft.replyTo == nil
        VStack(spacing: 0) {
            if signedIn {
                if !draft.suggestions.isEmpty { suggestions }
                if let row = draft.replyTo { reply(row) }
            }
            // In the same place in both cases: it shows the settings and the sign-in.
            HStack(alignment: .bottom, spacing: 8) {
                MainMenu(channel: draft.login, openChannel: openChannel, showMentions: showMentions)
                if signedIn {
                    field
                } else {
                    signInField
                }
                sendButton(signedIn: signedIn)
            }
            // The suggestions have some room around them already.
            .padding(.top, belowSuggestions ? 0 : 6)
            // Close to the line for the home gesture.
            .padding(.bottom, atBottom && !showsEmotes ? 2 : 6)
            // When the phone is held sideways, a corner is only in the way at the side
            // that the chat reaches to.
            .padding(.horizontal, atBottom && !showsEmotes && height != .compact ? 24 : 12)
            .padding(wideSide, atBottom && !showsEmotes ? 12 : 0)
            if showsEmotes { EmotePanel(draft: draft) }
        }
        .padding(.bottom, room)
    }

    /// Looks like the message field, but nothing can be written in it.
    private var signInField: some View {
        Button { signIn.start() } label: {
            Text("Sign in to chat")
                .font(Font(MessageField.font))
                .foregroundStyle(Color(preferences.values.color(\.muted)))
                .padding(MessageField.padding)
                .frame(maxWidth: .infinity, minHeight: 38, alignment: .leading)
                .background(Color(preferences.values.color(\.field)), in: .rect(cornerRadius: 19))
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .disabled(signIn.running)
        .geometryGroup()
    }

    private var field: some View {
        HStack(alignment: .bottom, spacing: 0) {
            MessageField(draft: draft, send: send)
                .overlay(alignment: .topLeading) {
                    if draft.text.isEmpty {
                        Text("Message")
                            .foregroundStyle(Color(preferences.values.color(\.muted)))
                            .padding(MessageField.padding)
                            .allowsHitTesting(false)
                            .accessibilityHidden(true)
                    }
                }
            // Only when it matters.
            if let left = charsLeft(typed: draft.text), left < 50 {
                Text(verbatim: "\(left)")
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(Color(preferences.values.color(left < 0 ? \.red : \.muted)))
                    .frame(height: 38)
                    .accessibilityLabel("\(Int(left)) characters left")
            }
            Button(action: draft.toggleEmotes) {
                Image(systemName: draft.showsEmotes ? "keyboard" : "face.smiling")
                    .contentTransition(.identity)
                    .animation(nil, value: draft.showsEmotes)
                    .font(.title3)
                    .frame(width: 44, height: 38)
                    .contentShape(.rect)
            }
            .accessibilityLabel(draft.showsEmotes ? "Show the keyboard" : "Show emotes")
        }
        .background(Color(preferences.values.color(\.field)), in: .rect(cornerRadius: 19))
        // As one: with the keyboard, the placeholder would get ahead of the field.
        .geometryGroup()
    }

    private func send() {
        Task { if await draft.send() { sent() } }
    }

    private func sendButton(signedIn: Bool) -> some View {
        Button(action: send) {
            Image(.send)
                .frame(width: 38, height: 38)
                .contentShape(.rect)
        }
        .disabled(!signedIn || draft.isEmpty || draft.sending)
        .accessibilityLabel("Send")
        .geometryGroup()
    }

    private func reply(_ row: Row) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "arrowshape.turn.up.left").foregroundStyle(Color(preferences.values.color(\.muted)))
            Text("\(Text(row.name).bold()) \(row.text)").lineLimit(1)
            Spacer(minLength: 0)
            Button { draft.reply(to: nil) } label: {
                Image(systemName: "xmark").frame(width: 44, height: 36)
            }
            .accessibilityLabel("Do not reply")
        }
        .font(.footnote)
        .padding(.leading, 12)
        .geometryGroup()
    }

    /// Users have their own colours, if that is wanted.
    private func color(_ suggestion: Suggestion) -> Color {
        let values = preferences.values
        guard values.colorsMentions, let color = suggestion.color else { return .primary }
        return Color(values.nameColor(color, on: \.field))
    }

    private var suggestions: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            LazyHStack(spacing: 4) {
                ForEach(draft.suggestions, id: \.self) { suggestion in
                    Button { draft.complete(suggestion) } label: {
                        Group {
                            if let url = suggestion.image {
                                SuggestedEmote(url: url, name: suggestion.label)
                            } else {
                                Text(suggestion.label).font(.subheadline.bold())
                                    .foregroundStyle(color(suggestion))
                                    .padding(.horizontal, 10)
                                    .frame(minWidth: 44)
                                    .frame(height: 36)
                                    .background(Color(preferences.values.color(\.field)), in: .capsule)
                            }
                        }
                        .frame(height: 44)
                        // The room around it can be tapped too.
                        .contentShape(.rect)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(suggestion.label)
                }
            }
            .padding(.horizontal, 4)
        }
        .frame(height: 44)
        .geometryGroup()
    }
}

/// An emote, or its name if there is no picture of it.
private struct SuggestedEmote: View {
    let url: String
    let name: String
    @State private var picture: Picture?
    @State private var missing = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Group {
            if let picture {
                TimelineView(.animation(minimumInterval: 1 / 30, paused: !picture.isAnimated || reduceMotion)) { _ in
                    Image(decorative: picture.frames[picture.frame(at: Pictures.now)], scale: 1).resizable().scaledToFit()
                }
            } else if missing {
                Text(name).font(.subheadline)
            } else {
                Color.clear.frame(width: 28)
            }
        }
        .frame(height: 28)
        .onAppear(perform: find)
        .onReceive(NotificationCenter.default.publisher(for: Pictures.loaded)) { _ in find() }
    }

    private func find() {
        guard picture == nil else { return }
        picture = Pictures.shared.picture(url)
        missing = picture == nil && Pictures.shared.isMissing(url)
    }
}

/// Room for an emote in the message field, in place of its name and the codes
/// of its effects, and for those drawn over it.
private final class EmoteRoom: NSTextAttachment {
    struct Look: Equatable {
        let url: String
        let effects: UInt32
    }

    struct Part {
        let look: Look
        let picture: Picture
        /// The width by the height, without effects.
        let ratio: CGFloat

        init(url: String, effects: UInt32, picture: Picture, ratio: CGFloat) {
            look = Look(url: url, effects: effects)
            self.picture = picture
            self.ratio = ratio
        }

        /// Without effects it is `height` high.
        func size(_ height: CGFloat) -> EmoteSize {
            emoteSize(effects: look.effects, width: Float((height * min(ratio, 6)).rounded()), height: Float(height))
        }
    }

    /// What is sent.
    let words: [String]
    let parts: [Part]
    let sizes: [EmoteSize]
    /// Only the first frame, until the pictures are there.
    let standsIn: Bool

    init(_ words: [String], _ parts: [Part], standsIn: Bool = false) {
        self.words = words
        self.parts = parts
        self.standsIn = standsIn
        // As high as a line, so that the field does not grow.
        let font = MessageField.font, height = font.lineHeight.rounded()
        sizes = parts.map { $0.size(height) }
        super.init(data: nil, ofType: nil)
        let width = CGFloat(sizes.map(\.width).max() ?? 0)
        bounds = CGRect(x: 0, y: ((font.capHeight - height) / 2).rounded(), width: width, height: height)
        // Without one, a document is drawn.
        image = UIImage()
        accessibilityLabel = words.joined(separator: " ")
    }

    required init?(coder: NSCoder) { nil }
}

/// The text of the field as it is sent: with the words of the emotes, which are
/// kept apart from other words.
private struct Plain {
    private(set) var text = ""
    /// Which part of the text is which part of the field, in order.
    private var pieces: [(text: NSRange, field: NSRange)] = []

    init(_ written: NSAttributedString) {
        var afterEmote = false, end = 0
        func add(_ new: String) -> NSRange {
            let range = NSRange(location: end, length: new.utf16.count)
            text += new
            end = range.upperBound
            return range
        }
        written.enumerateAttribute(.attachment, in: NSRange(location: 0, length: written.length)) { value, range, _ in
            if let emote = value as? EmoteRoom {
                // The same emote twice in a row may be one range.
                for at in range.lowerBound..<range.upperBound {
                    if let last = text.last, !last.isWhitespace { _ = add(" ") }
                    let words = add(emote.words.joined(separator: " "))
                    pieces.append((words, NSRange(location: at, length: 1)))
                }
                afterEmote = true
            } else {
                let words = (written.string as NSString).substring(with: range)
                if afterEmote, let first = words.first, !first.isWhitespace { _ = add(" ") }
                pieces.append((add(words), range))
                afterEmote = false
            }
        }
    }

    /// Where a part of the text is in the field. `nil` if it starts or ends
    /// within an emote.
    func inField(_ range: NSRange) -> NSRange? {
        func place(_ at: Int) -> Int? {
            for (text, field) in pieces where text.lowerBound <= at && at <= text.upperBound {
                if at == text.lowerBound { return field.lowerBound }
                if at == text.upperBound { return field.upperBound }
                return text.length == field.length ? field.lowerBound + at - text.lowerBound : nil
            }
            return nil
        }
        guard let start = place(range.lowerBound), let end = place(range.upperBound), start < end else { return nil }
        return NSRange(location: start, length: end - start)
    }
}

/// A change of the text in the field that keeps the cursor where it belongs.
@MainActor
private struct Change {
    private(set) var text: NSMutableAttributedString
    private(set) var changed = false
    private var start: Int, end: Int

    init(_ field: UITextView) {
        text = NSMutableAttributedString(attributedString: field.attributedText)
        (start, end) = (field.selectedRange.lowerBound, field.selectedRange.upperBound)
    }

    mutating func replace(_ range: NSRange, with new: NSAttributedString) {
        let new = NSMutableAttributedString(attributedString: new)
        new.addAttributes(MessageField.look, range: NSRange(location: 0, length: new.length))
        text.replaceCharacters(in: range, with: new)
        func moved(_ place: Int) -> Int {
            if place >= range.upperBound { return place - range.length + new.length }
            return place > range.lowerBound ? range.lowerBound + new.length : place
        }
        (start, end) = (moved(start), moved(end))
        changed = true
    }

    mutating func moveCursor(by units: Int) {
        start += units
        end += units
    }

    func room(_ at: Int) -> EmoteRoom? {
        text.attribute(.attachment, at: at, effectiveRange: nil) as? EmoteRoom
    }

    func apply(to field: UITextView) {
        field.attributedText = text
        field.selectedRange = NSRange(location: start, length: end - start)
        field.typingAttributes = MessageField.look
    }
}

/// Shows a picture, and moves it while it is on screen.
private final class PictureView: UIView {
    let picture: Picture
    private var link: CADisplayLink?

    init(_ picture: Picture) {
        self.picture = picture
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        layer.contentsGravity = .resizeAspect
        layer.contents = picture.frames[0]
    }

    required init?(coder: NSCoder) { nil }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        link?.invalidate()
        link = nil
        guard window != nil, picture.isAnimated else { return }
        // It keeps the view, but only until the view leaves the window.
        let link = CADisplayLink(target: self, selector: #selector(step))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 15, maximum: 30, preferred: 30)
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    @objc private func step() {
        layer.contents = picture.frames[picture.frame(at: Pictures.now)]
    }
}

private extension NSAttributedString {
    /// The text before `end`, back to the last emote.
    func wordsBefore(_ end: Int) -> String {
        let before = (string as NSString).substring(to: end) as NSString
        let emote = before.range(of: "\u{FFFC}", options: .backwards)
        return emote.location == NSNotFound ? before as String : before.substring(from: NSMaxRange(emote))
    }
}

/// Draws the emotes in its text, and copies them as their names.
private final class EmoteTextView: UITextView {
    /// Asks for the emotes in the text to be shown.
    var showEmotes: () -> Void = {}
    private var pictures: [PictureView] = []

    override func layoutSubviews() {
        super.layoutSubviews()
        var old = pictures
        pictures = []
        let all = NSRange(location: 0, length: attributedText.length)
        attributedText.enumerateAttribute(.attachment, in: all) { value, range, _ in
            guard let emote = value as? EmoteRoom,
                  let start = position(from: beginningOfDocument, offset: range.location),
                  let end = position(from: start, offset: 1), let place = textRange(from: start, to: end)
            else { return }
            let room = firstRect(for: place)
            guard !room.isNull, !room.isInfinite else { return }
            for (index, (part, size)) in zip(emote.parts, emote.sizes).enumerated() {
                let view: PictureView
                if let index = old.firstIndex(where: { $0.picture === part.picture }) {
                    view = old.remove(at: index)
                } else {
                    view = PictureView(part.picture)
                    addSubview(view)
                }
                let (width, height) = (CGFloat(size.width), CGFloat(size.height))
                view.layer.zPosition = CGFloat(index)
                // A movement also draws around the emote.
                view.frame = CGRect(
                    x: room.minX + (emote.bounds.width - width) / 2, y: room.midY - height / 2,
                    width: width, height: height
                ).insetBy(dx: -CGFloat(size.marginX), dy: -CGFloat(size.marginY))
                pictures.append(view)
            }
        }
        old.forEach { $0.removeFromSuperview() }
    }

    /// Of an emote with codes or others over it, only the last word is deleted.
    override func deleteBackward() {
        let cursor = selectedRange
        guard cursor.length == 0, cursor.location > 0, markedTextRange == nil,
              let emote = attributedText.attribute(.attachment, at: cursor.location - 1, effectiveRange: nil)
                as? EmoteRoom, emote.words.count > 1
        else { return super.deleteBackward() }
        var change = Change(self)
        change.replace(
            NSRange(location: cursor.location - 1, length: 1),
            with: NSAttributedString(string: emote.words.dropLast().joined(separator: " ")))
        change.apply(to: self)
        delegate?.textViewDidChange?(self)
        showEmotes()
    }

    override func paste(_ sender: Any?) {
        guard let text = UIPasteboard.general.string else { return }
        // A message is a single line.
        let lines = text.replacingOccurrences(of: "\u{FFFC}", with: "").split(whereSeparator: \.isNewline)
        guard !lines.isEmpty else { return }
        insertText(lines.joined(separator: " "))
        showEmotes()
    }

    override func copy(_ sender: Any?) {
        UIPasteboard.general.string = Plain(attributedText.attributedSubstring(from: selectedRange)).text
    }

    override func cut(_ sender: Any?) {
        copy(sender)
        if let selectedTextRange { replace(selectedTextRange, withText: "") }
    }
}

/// The text field. SwiftUI's own does not tell where the cursor is.
private struct MessageField: UIViewRepresentable {
    static let padding = EdgeInsets(top: 8, leading: 14, bottom: 8, trailing: 14)
    static var font: UIFont { .preferredFont(forTextStyle: .body) }
    static var look: [NSAttributedString.Key: Any] {
        [.font: font, .foregroundColor: PreferencesModel.shared.values.color(\.text)]
    }
    let draft: Draft
    let send: () -> Void

    func makeCoordinator() -> Coordinator { Coordinator(draft) }

    func makeUIView(context: Context) -> UITextView {
        let field = EmoteTextView()
        field.delegate = context.coordinator
        field.font = Self.font
        field.attributedText = draft.written
        field.typingAttributes = Self.look
        // Dragged text would lose its emotes.
        field.textDragInteraction?.isEnabled = false
        field.adjustsFontForContentSizeCategory = true
        field.backgroundColor = .clear
        field.textContainerInset = UIEdgeInsets(
            top: Self.padding.top, left: Self.padding.leading, bottom: Self.padding.bottom, right: Self.padding.trailing)
        field.textContainer.lineFragmentPadding = 0
        field.returnKeyType = .send
        field.enablesReturnKeyAutomatically = true
        // The names of emotes depend on the case.
        field.autocapitalizationType = .none
        // Its bubble above the word covers the suggestions, and takes the taps
        // meant for them. It would change the names of emotes, too.
        field.autocorrectionType = .no
        field.accessibilityLabel = String(localized: "Message")
        field.showEmotes = { [weak draft] in draft?.showAllEmotes() }
        draft.field = field
        // The settings may have changed since it was written.
        draft.colorMentions()
        return field
    }

    func updateUIView(_ field: UITextView, context: Context) {
        context.coordinator.send = send
    }

    /// As high as the text, up to five lines.
    func sizeThatFits(_ size: ProposedViewSize, uiView field: UITextView, context: Context) -> CGSize? {
        guard let width = size.width, width.isFinite, width > 0 else { return nil }
        let needed = field.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
        let most = 5 * Self.font.lineHeight + Self.padding.top + Self.padding.bottom
        return CGSize(width: width, height: ceil(min(needed, most)))
    }

    final class Coordinator: NSObject, UITextViewDelegate {
        private let draft: Draft
        var send: () -> Void = {}

        init(_ draft: Draft) { self.draft = draft }

        func textViewDidBeginEditing(_ field: UITextView) { draft.coverEmotes() }
        func textViewDidChange(_ field: UITextView) { draft.edited() }
        func textViewDidChangeSelection(_ field: UITextView) {
            // Next to an emote, too, text is to look like text.
            if field.markedTextRange == nil { field.typingAttributes = MessageField.look }
            draft.edited()
        }

        func textView(_ field: UITextView, shouldChangeTextIn range: NSRange, replacementText text: String) -> Bool {
            guard text == "\n" else { return true }
            send()
            return false
        }
    }
}
