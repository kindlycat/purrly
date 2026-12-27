import SwiftUI

/// A message being written in a channel.
@MainActor
final class Draft: ObservableObject {
    @Published private(set) var text = ""
    @Published private(set) var suggestions: [Suggestion] = []
    @Published private(set) var replyTo: Row?
    @Published private(set) var problem: LocalizedStringKey?
    @Published private(set) var sending = false
    /// The field it is written in, while there is one.
    fileprivate weak var field: UITextView?
    private let channel: Channel
    /// What the suggestions were asked for, and how much of it they replace.
    private var asked = ""
    private var replaces = 0

    init(_ channel: Channel) { self.channel = channel }

    var isEmpty: Bool { text.allSatisfy(\.isWhitespace) }

    func reply(to row: Row?) {
        replyTo = row
        problem = nil
        if row != nil { field?.becomeFirstResponder() }
    }

    /// The text in the field or its cursor changed.
    fileprivate func edited() {
        guard let field else { return }
        if text != field.text {
            text = field.text
            problem = nil
        }
        // Not amid a character that is being composed from several keys.
        let selected = field.selectedRange
        let complete = selected.length == 0 && field.markedTextRange == nil
        let before = complete ? (text as NSString).substring(to: selected.location) : ""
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
        let text = field.text as NSString
        // In the middle of a message there may be a space already.
        let spaced = end < text.length && text.character(at: end) == 32
        let new = suggestion.text + (spaced ? "" : " ")
        field.text = text.replacingCharacters(in: NSRange(location: end - replaces, length: replaces), with: new)
        let cursor = end - replaces + (new as NSString).length + (spaced ? 1 : 0)
        field.selectedRange = NSRange(location: cursor, length: 0)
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
            if let field { field.text = "" } else { text = "" }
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
            LazyHStack(spacing: 6) {
                ForEach(draft.suggestions, id: \.self) { suggestion in
                    Button { draft.complete(suggestion) } label: {
                        Group {
                            if let url = suggestion.image {
                                EmoteImage(url: url, name: suggestion.label)
                                    .padding(.horizontal, 4)
                            } else {
                                Text(suggestion.label).font(.subheadline)
                                    .padding(.horizontal, 10)
                                    .frame(minWidth: 44)
                                    .frame(height: 36)
                                    .background(Color(.secondarySystemFill), in: .capsule)
                            }
                        }
                        .frame(minWidth: 44)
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

/// An emote that stands still, or its name if there is no picture of it.
private struct EmoteImage: View {
    let url: String
    let name: String
    @State private var picture: Picture?
    @State private var missing = false

    var body: some View {
        Group {
            if let picture {
                Image(decorative: picture.frames[0], scale: 1).resizable().scaledToFit()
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

/// The text field. SwiftUI's own does not tell where the cursor is.
private struct MessageField: UIViewRepresentable {
    static let padding = EdgeInsets(top: 8, leading: 14, bottom: 8, trailing: 14)
    let draft: Draft
    let send: () -> Void

    func makeCoordinator() -> Coordinator { Coordinator(draft) }

    func makeUIView(context: Context) -> UITextView {
        let field = UITextView()
        field.delegate = context.coordinator
        field.text = draft.text
        field.font = .preferredFont(forTextStyle: .body)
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
        let most = 5 * (field.font?.lineHeight ?? 20) + Self.padding.top + Self.padding.bottom
        return CGSize(width: width, height: ceil(min(needed, most)))
    }

    final class Coordinator: NSObject, UITextViewDelegate {
        private let draft: Draft
        var send: () -> Void = {}

        init(_ draft: Draft) { self.draft = draft }

        func textViewDidChange(_ field: UITextView) { draft.edited() }
        func textViewDidChangeSelection(_ field: UITextView) { draft.edited() }

        func textView(_ field: UITextView, shouldChangeTextIn range: NSRange, replacementText text: String) -> Bool {
            guard text == "\n" else { return true }
            send()
            return false
        }
    }
}
