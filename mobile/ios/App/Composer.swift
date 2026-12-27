import Combine
import SwiftUI

/// A message being written in a channel.
@MainActor
final class Draft: ObservableObject {
    /// As it is sent, with the names of emotes.
    @Published private(set) var text = ""
    @Published private(set) var suggestions: [Suggestion] = []
    @Published private(set) var replyTo: Row?
    @Published private(set) var problem: LocalizedStringKey?
    @Published private(set) var sending = false
    /// The field it is written in, while there is one.
    fileprivate weak var field: UITextView?
    /// As it is in the field, with the pictures of emotes.
    fileprivate private(set) var written = NSAttributedString()
    private let channel: Channel
    /// What the suggestions were asked for, and how much of it they replace.
    private var asked = ""
    private var replaces = 0
    /// Emotes that are to be shown, by name, until their pictures are there.
    private var awaited: Set<String> = []
    private var loaded: AnyCancellable?

    init(_ channel: Channel) {
        self.channel = channel
        loaded = NotificationCenter.default.publisher(for: Pictures.loaded).sink { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, !self.awaited.isEmpty else { return }
                Task { await self.showEmotes() }
            }
        }
    }

    var isEmpty: Bool { text.allSatisfy(\.isWhitespace) }

    func reply(to row: Row?) {
        replyTo = row
        problem = nil
        if row != nil { field?.becomeFirstResponder() }
    }

    /// The text in the field or its cursor changed.
    fileprivate func edited() {
        guard let field else { return }
        written = field.attributedText
        // Emotes may have moved.
        field.setNeedsLayout()
        let plain = written.plain
        if text != plain {
            text = plain
            problem = nil
        }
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
        let new = NSMutableAttributedString()
        if let url = suggestion.image, let picture = Pictures.shared.picture(url) {
            let part = WrittenEmote.Part(name: suggestion.text, picture: picture, overlay: suggestion.overlay)
            new.append(NSAttributedString(attachment: WrittenEmote([part])))
        } else {
            new.append(NSAttributedString(string: suggestion.text))
        }
        if !spaced { new.append(NSAttributedString(string: " ")) }
        change.replace(NSRange(location: end - replaces, length: replaces), with: new)
        if spaced { change.moveCursor(by: 1) }
        change.stackEmotes()
        change.apply(to: field)
        suggestions = []
        edited()
    }

    /// Something was pasted: shows all emotes in the text as pictures.
    fileprivate func pasted() {
        Task { await showEmotes(all: true) }
    }

    /// Shows the emotes that were written as pictures, once there is a space
    /// after them. Those without a picture yet follow when it is there.
    private func showEmotes(all: Bool = false) async {
        guard let field, field.markedTextRange == nil, let text = field.text else { return }
        let names = await channel.emoteNames(text: text)
        // Something was typed in the meantime.
        guard field.text == text else { return await showEmotes(all: all) }
        guard field.markedTextRange == nil else { return }
        let units = text as NSString, cursor = field.selectedRange
        let wanted = names.filter { emote in
            let start = Int(emote.start), end = start + Int(emote.length)
            let writing = cursor.location <= end && start <= NSMaxRange(cursor)
            return all || awaited.contains(emote.name) || (end < units.length && !writing)
        }
        awaited = []
        var change = Change(field)
        // From the end, so that the places of the others stay right.
        for emote in wanted.reversed() {
            guard let picture = Pictures.shared.picture(emote.image) else {
                if !Pictures.shared.isMissing(emote.image) { awaited.insert(emote.name) }
                continue
            }
            let part = WrittenEmote.Part(name: emote.name, picture: picture, overlay: emote.overlay)
            change.replace(
                NSRange(location: Int(emote.start), length: Int(emote.length)),
                with: NSAttributedString(attachment: WrittenEmote([part])))
        }
        change.stackEmotes()
        guard change.changed else { return }
        change.apply(to: field)
        suggestions = []
        edited()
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
    let sent: () -> Void
    @ObservedObject private var account = AccountModel.shared
    @ObservedObject private var signIn = SignInModel.shared

    var body: some View {
        if case .signedIn = account.state {
            VStack(spacing: 0) {
                if !draft.suggestions.isEmpty { suggestions }
                if let row = draft.replyTo { reply(row) }
                if let problem = draft.problem {
                    Text(problem)
                        .font(.footnote)
                        .foregroundStyle(.red)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 12)
                        .padding(.top, 6)
                }
                field
            }
        } else {
            Button("Sign in to chat") { signIn.start() }
                .disabled(signIn.running)
                .frame(maxWidth: .infinity, minHeight: 44)
        }
    }

    private var field: some View {
        HStack(alignment: .bottom, spacing: 0) {
            MessageField(draft: draft, send: send)
                .overlay(alignment: .topLeading) {
                    if draft.text.isEmpty {
                        Text("Message")
                            .foregroundStyle(.tertiary)
                            .padding(MessageField.padding)
                            .allowsHitTesting(false)
                            .accessibilityHidden(true)
                    }
                }
                .background(Color(.secondarySystemFill), in: .rect(cornerRadius: 19))
                .padding(.vertical, 6)
                .padding(.leading, 12)
            VStack(spacing: 0) {
                // Only when it matters.
                if let left = charsLeft(typed: draft.text), left < 50 {
                    Text(verbatim: "\(left)")
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(left < 0 ? .red : .secondary)
                        .accessibilityLabel("\(Int(left)) characters left")
                }
                Button(action: send) {
                    Image(systemName: "arrow.up.circle.fill").font(.title).frame(width: 52, height: 50)
                }
                .disabled(draft.isEmpty || draft.sending)
                .accessibilityLabel("Send")
            }
        }
    }

    private func send() {
        Task { if await draft.send() { sent() } }
    }

    private func reply(_ row: Row) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "arrowshape.turn.up.left").foregroundStyle(.secondary)
            Text("\(Text(row.name).bold()) \(row.text)").lineLimit(1)
            Spacer(minLength: 0)
            Button { draft.reply(to: nil) } label: {
                Image(systemName: "xmark").frame(width: 44, height: 36)
            }
            .accessibilityLabel("Do not reply")
        }
        .font(.footnote)
        .padding(.leading, 12)
    }

    private var suggestions: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            LazyHStack(spacing: 4) {
                ForEach(draft.suggestions, id: \.self) { suggestion in
                    Button { draft.complete(suggestion) } label: {
                        Group {
                            if let url = suggestion.image {
                                EmoteImage(url: url, name: suggestion.label)
                            } else {
                                Text(suggestion.label).font(.subheadline)
                                    .padding(.horizontal, 10)
                                    .frame(minWidth: 44)
                                    .frame(height: 36)
                                    .background(Color(.secondarySystemFill), in: .capsule)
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
            .padding(.horizontal, 12)
        }
        .frame(height: 44)
    }
}

/// An emote, or its name if there is no picture of it.
private struct EmoteImage: View {
    let url: String
    let name: String
    @State private var picture: Picture?
    @State private var missing = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Group {
            if let picture {
                let still = !picture.isAnimated || reduceMotion || ProcessInfo.processInfo.isLowPowerModeEnabled
                TimelineView(.animation(minimumInterval: 1 / 30, paused: still)) { _ in
                    // The same clock as in the chat.
                    let frame = still ? 0 : picture.frame(at: CACurrentMediaTime())
                    Image(decorative: picture.frames[frame], scale: 1).resizable().scaledToFit()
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

/// Room for an emote in the message field, in place of its name, and for those
/// drawn over it.
private final class WrittenEmote: NSTextAttachment {
    struct Part {
        let name: String
        let picture: Picture
        /// Whether it goes over an emote before it.
        let overlay: Bool

        func size(_ height: CGFloat) -> CGSize {
            let first = picture.frames[0]
            let width = (height * CGFloat(first.width) / CGFloat(max(1, first.height))).rounded()
            return CGSize(width: width, height: height)
        }
    }

    let parts: [Part]
    var name: String { parts.map(\.name).joined(separator: " ") }

    init(_ parts: [Part]) {
        self.parts = parts
        super.init(data: nil, ofType: nil)
        // As high as a line, so that the field does not grow.
        let font = MessageField.font, height = font.lineHeight.rounded()
        let width = parts.map { $0.size(height).width }.max() ?? 0
        bounds = CGRect(x: 0, y: ((font.capHeight - height) / 2).rounded(), width: width, height: height)
        // Without one, a document is drawn.
        image = UIImage()
        accessibilityLabel = name
    }

    required init?(coder: NSCoder) { nil }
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

    /// Puts overlays onto the emote before them, as the chat does. Not while
    /// the cursor is between the two.
    mutating func stackEmotes() {
        var at = 1
        while at < text.length {
            defer { at += 1 }
            guard let over = emote(at), over.parts[0].overlay else { continue }
            var gap = at
            while gap > 0, [32, 9, 10, 13].contains((text.string as NSString).character(at: gap - 1)) { gap -= 1 }
            guard gap > 0, let under = emote(gap - 1), end < gap || start > at else { continue }
            replace(
                NSRange(location: gap - 1, length: at - gap + 2),
                with: NSAttributedString(attachment: WrittenEmote(under.parts + over.parts)))
            at = gap - 1
        }
    }

    private func emote(_ at: Int) -> WrittenEmote? {
        text.attribute(.attachment, at: at, effectiveRange: nil) as? WrittenEmote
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
        guard !ProcessInfo.processInfo.isLowPowerModeEnabled, !UIAccessibility.isReduceMotionEnabled else { return }
        layer.contents = picture.frames[picture.frame(at: CACurrentMediaTime())]
    }
}

private extension NSAttributedString {
    /// With the names of the emotes, which are kept apart from other words.
    var plain: String {
        var plain = "", afterEmote = false
        enumerateAttribute(.attachment, in: NSRange(location: 0, length: length)) { value, range, _ in
            if let emote = value as? WrittenEmote {
                // The same emote twice in a row may be one range.
                for _ in 0..<range.length {
                    if let last = plain.last, !last.isWhitespace { plain += " " }
                    plain += emote.name
                }
                afterEmote = true
            } else {
                let text = (string as NSString).substring(with: range).replacingOccurrences(of: "\u{FFFC}", with: "")
                guard let first = text.first else { return }
                if afterEmote, !first.isWhitespace { plain += " " }
                plain += text
                afterEmote = false
            }
        }
        return plain
    }

    /// The text before `end`, back to the last emote.
    func wordsBefore(_ end: Int) -> String {
        let before = (string as NSString).substring(to: end) as NSString
        let emote = before.range(of: "\u{FFFC}", options: .backwards)
        return emote.location == NSNotFound ? before as String : before.substring(from: NSMaxRange(emote))
    }
}

/// Draws the emotes in its text, and copies them as their names.
private final class EmoteTextView: UITextView {
    var pasted: () -> Void = {}
    private var pictures: [PictureView] = []

    override func layoutSubviews() {
        super.layoutSubviews()
        var old = pictures
        pictures = []
        let all = NSRange(location: 0, length: attributedText.length)
        attributedText.enumerateAttribute(.attachment, in: all) { value, range, _ in
            guard let emote = value as? WrittenEmote,
                  let start = position(from: beginningOfDocument, offset: range.location),
                  let end = position(from: start, offset: 1), let place = textRange(from: start, to: end)
            else { return }
            let room = firstRect(for: place)
            guard !room.isNull, !room.isInfinite else { return }
            for (index, part) in emote.parts.enumerated() {
                let view: PictureView
                if let index = old.firstIndex(where: { $0.picture === part.picture }) {
                    view = old.remove(at: index)
                } else {
                    view = PictureView(part.picture)
                    addSubview(view)
                }
                let size = part.size(emote.bounds.height)
                view.layer.zPosition = CGFloat(index)
                view.frame = CGRect(
                    x: room.minX + (emote.bounds.width - size.width) / 2, y: room.midY - size.height / 2,
                    width: size.width, height: size.height)
                pictures.append(view)
            }
        }
        old.forEach { $0.removeFromSuperview() }
    }

    /// Of an emote with others over it, only the last one is deleted.
    override func deleteBackward() {
        let cursor = selectedRange
        guard cursor.length == 0, cursor.location > 0, markedTextRange == nil,
              let emote = attributedText.attribute(.attachment, at: cursor.location - 1, effectiveRange: nil)
                as? WrittenEmote, emote.parts.count > 1
        else { return super.deleteBackward() }
        var change = Change(self)
        change.replace(
            NSRange(location: cursor.location - 1, length: 1),
            with: NSAttributedString(attachment: WrittenEmote(emote.parts.dropLast())))
        change.apply(to: self)
        delegate?.textViewDidChange?(self)
    }

    override func paste(_ sender: Any?) {
        guard let text = UIPasteboard.general.string else { return }
        // A message is a single line.
        let lines = text.split(whereSeparator: \.isNewline)
        guard !lines.isEmpty else { return }
        insertText(lines.joined(separator: " "))
        pasted()
    }

    override func copy(_ sender: Any?) {
        UIPasteboard.general.string = attributedText.attributedSubstring(from: selectedRange).plain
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
    static var look: [NSAttributedString.Key: Any] { [.font: font, .foregroundColor: UIColor.label] }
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
        field.pasted = { [weak draft] in draft?.pasted() }
        draft.field = field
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
