import UIKit

/// What the rows look like.
struct Look: Equatable {
    var preferences: Preferences
    var fontSize: CGFloat
}

/// A row of the chat with its text laid out, so that showing it is quick.
/// Not changed after it was made, so it can be handed to the main thread.
final class LaidRow: @unchecked Sendable {
    struct Picture {
        let url: String
        let effects: UInt32
        /// With the room that a movement takes around the emote.
        let frame: CGRect
    }

    let row: Row
    let preferences: Preferences
    let height: CGFloat
    /// Whether there was no room for all of the text.
    let isCut: Bool
    private(set) var pictures: [Picture] = []
    /// Below the text.
    let blocks: [PreviewBlock]
    /// To be looked up when the row is shown.
    let links: [String]
    private let storage: NSTextStorage
    private let layout = NSLayoutManager()
    private let container: NSTextContainer
    private let padding: CGPoint

    /// Shows at most so many `lines`, or all of them if that is 0.
    init(_ row: Row, width: CGFloat, look: Look, lines: Int = 0) {
        self.row = row
        preferences = look.preferences
        let padding = CGPoint(x: 4, y: preferences.compact ? 1 : 4)
        self.padding = padding
        var text = RowText(look)
        text.add(row)
        storage = NSTextStorage(attributedString: text.string)
        let size = CGSize(width: max(1, width - 2 * padding.x), height: .greatestFiniteMagnitude)
        container = NSTextContainer(size: size)
        container.lineFragmentPadding = 0
        container.maximumNumberOfLines = lines
        if lines > 0 { container.lineBreakMode = .byTruncatingTail }
        layout.addTextContainer(container)
        storage.addLayoutManager(layout)
        layout.ensureLayout(for: container)
        // The glyphs that are seen.
        var seen = layout.glyphRange(for: container)
        if lines > 0, seen.length > 0 {
            let cut = layout.truncatedGlyphRange(inLineFragmentForGlyphAt: NSMaxRange(seen) - 1)
            if cut.location != NSNotFound { seen.length = max(0, cut.location - seen.location) }
        }
        isCut = lines > 0 && NSMaxRange(seen) < layout.numberOfGlyphs
        let end = padding.y + ceil(layout.usedRect(for: container).height)
        (blocks, links) = PreviewBlock.blocks(
            for: row, preferences, left: padding.x, top: end, width: size.width)
        height = (blocks.last.map { $0.frame.maxY + 2 } ?? end) + padding.y
        for picture in text.pictures {
            let glyph = layout.glyphIndexForCharacter(at: picture.at)
            if isCut, !NSLocationInRange(glyph, seen) { continue }
            let line = layout.lineFragmentRect(forGlyphAt: glyph, effectiveRange: nil)
            let place = layout.location(forGlyphAt: glyph)
            // `place` is the lower left corner of the room, not on the baseline.
            // An emote and those over it are centred on each other.
            let room = picture.room.bounds.size, size = picture.size
            let origin = CGPoint(
                x: padding.x + line.minX + place.x + (room.width - size.width) / 2,
                y: padding.y + line.minY + place.y - (room.height + size.height) / 2)
            let frame = CGRect(origin: origin, size: size)
                .insetBy(dx: -picture.margin.width, dy: -picture.margin.height)
            pictures.append(Picture(url: picture.url, effects: picture.effects, frame: frame))
        }
    }

    func draw() {
        layout.drawGlyphs(forGlyphRange: layout.glyphRange(for: container), at: padding)
    }

    func link(at point: CGPoint) -> URL? { attribute(RowText.link, at: point) as? URL }

    /// The user whose name is there, as they are to be mentioned.
    func name(at point: CGPoint) -> String? { attribute(RowText.name, at: point) as? String }

    private func attribute(_ key: NSAttributedString.Key, at point: CGPoint) -> Any? {
        let point = CGPoint(x: point.x - padding.x, y: point.y - padding.y)
        let glyph = layout.glyphIndex(for: point, in: container)
        let bounds = layout.boundingRect(forGlyphRange: NSRange(location: glyph, length: 1), in: container)
        guard bounds.insetBy(dx: -8, dy: -4).contains(point) else { return nil }
        let index = layout.characterIndexForGlyph(at: glyph)
        return storage.attribute(key, at: index, effectiveRange: nil)
    }
}

/// A user's name as it is shown, unless that is no name to mention.
private func mentionName(_ shown: some StringProtocol, login: String) -> String? {
    if login.isEmpty { return nil }
    return shown.lowercased() == login.lowercased() ? String(shown) : login
}

extension Row {
    /// The sender, as they are to be mentioned.
    var mentionName: String? { Purrly.mentionName(name, login: login) }
}

/// The text of a row, with room for its pictures.
private struct RowText {
    static let link = NSAttributedString.Key("purrly.link")
    static let name = NSAttributedString.Key("purrly.name")

    struct Picture {
        let at: Int
        let url: String
        var effects: UInt32 = 0
        let size: CGSize
        var margin = CGSize.zero
        /// Shared with the pictures drawn over it, and as wide as the widest.
        let room: NSTextAttachment
    }

    let string = NSMutableAttributedString()
    var pictures: [Picture] = []
    private let font: UIFont, bold: UIFont, small: UIFont
    private let emoteHeight: CGFloat
    private let preferences: Preferences
    private let normal: UIColor, muted: UIColor

    init(_ look: Look) {
        let fontSize = look.fontSize
        preferences = look.preferences
        normal = preferences.color(\.text)
        muted = preferences.color(\.muted)
        font = .systemFont(ofSize: fontSize)
        bold = .boldSystemFont(ofSize: fontSize)
        small = .systemFont(ofSize: fontSize * 0.85)
        emoteHeight = (fontSize * 28 / 15).rounded()
    }

    mutating func add(_ row: Row) {
        // Headings, in the order of the desktop app.
        if let hold = row.hold {
            add("AutoMod ", small, preferences.textColor(\.purple, on: row))
            add(String(localized: "held a message for reason: \(hold.reason)"), small, muted)
            switch hold.status {
            case .pending: break
            case .allowed: add(" · " + String(localized: "Allowed"), small, muted)
            case .denied: add(" · " + String(localized: "Denied"), small, muted)
            case .expired: add(" · " + String(localized: "Expired"), small, muted)
            }
            add("\n", small, muted)
        }
        switch row.kind {
        case .announcement:
            add(String(localized: "Announcement") + "\n", small, preferences.labelColor(of: row))
        case .event(let text, let raid):
            if raid { add(String(localized: "Raid") + "\n", small, preferences.labelColor(of: row)) }
            // Without a message, the description is the row itself.
            if !row.text.isEmpty { add(text + "\n", small, muted) }
        default: break
        }
        if row.first, !row.own { add(String(localized: "First time chatter") + "\n", small, muted) }
        if let reply = row.reply {
            let start = string.length
            add("↪\u{FE0E} \(reply.name): \(reply.text)\n", small, muted)
            // On a single line, as much as there is room for.
            let line = NSMutableParagraphStyle()
            line.lineBreakMode = .byTruncatingTail
            string.addAttribute(.paragraphStyle, value: line, range: NSRange(location: start, length: string.length - start))
        }
        if let time = preferences.time.text(row.time) {
            add(time + " ", .monospacedDigitSystemFont(ofSize: small.pointSize, weight: .regular), muted)
        }
        var color = normal
        switch row.kind {
        case .notice: color = muted
        case .event(let text, _):
            if row.text.isEmpty { return add(text, font, color) }
        case .announcement: break
        case .action: color = nameColor(row.color)
        case .message: break
        }
        if row.kind != .notice {
            let side = (font.pointSize * 1.2).rounded()
            for badge in row.badges {
                picture(badge, CGSize(width: side, height: side))
                add(" ", small, color)
            }
            let start = string.length
            add(row.name, bold, nameColor(row.color))
            if let name = row.mentionName { mark(name, from: start) }
            add(row.kind == .action ? " " : ": ", bold, nameColor(row.color))
        }
        let start = string.length
        add(row.parts, color)
        // What AutoMod found blocked in it.
        let message = NSRange(location: start, length: string.length - start)
        for term in row.hold?.blocked ?? [] {
            var rest = message
            while case let found = (string.string as NSString).range(of: term, options: .literal, range: rest),
                  found.location != NSNotFound {
                string.addAttribute(.foregroundColor, value: preferences.textColor(\.red, on: row), range: found)
                rest = NSRange(location: NSMaxRange(found), length: NSMaxRange(message) - NSMaxRange(found))
            }
        }
    }

    private mutating func add(_ parts: [Part], _ color: UIColor) {
        // Where the last emote is, for overlays.
        var last: (at: Int, room: NSTextAttachment)?
        for part in parts {
            switch part {
            case .text(let text):
                add(text, font, color)
                if !text.allSatisfy(\.isWhitespace) { last = nil }
            case .link(let text, let url, _):
                add(text, font, preferences.color(\.link), url: URL(string: url))
                last = nil
            case .mention(let text, let login, let mentioned):
                let start = string.length
                add(text, bold, mentioned == nil || !preferences.colorsMentions ? color : nameColor(mentioned))
                if let name = mentionName(text.trimmingPrefix("@"), login: login) { mark(name, from: start) }
                last = nil
            case .emote(_, _, let url, let width, let height, let overlay, let effects, _):
                let ratio = height > 0 ? CGFloat(width) / CGFloat(height) : 1
                let room = emoteSize(
                    effects: effects, width: Float((emoteHeight * min(ratio, 6)).rounded()), height: Float(emoteHeight))
                let size = CGSize(width: CGFloat(room.width), height: CGFloat(room.height))
                let margin = CGSize(width: CGFloat(room.marginX), height: CGFloat(room.marginY))
                if overlay, let last {
                    let both = last.room.bounds.size
                    last.room.bounds = centred(
                        CGSize(width: max(both.width, size.width), height: max(both.height, size.height)))
                    pictures.append(Picture(
                        at: last.at, url: url, effects: effects, size: size, margin: margin, room: last.room))
                } else {
                    let at = string.length
                    last = (at, picture(url, size, effects, margin))
                }
            }
        }
    }

    /// Makes a tap on what was added since `start` mention this user.
    private func mark(_ name: String, from start: Int) {
        string.addAttribute(Self.name, value: name, range: NSRange(location: start, length: string.length - start))
    }

    private mutating func add(_ text: String, _ font: UIFont, _ color: UIColor, url: URL? = nil) {
        var attributes: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: color]
        if let url { attributes[Self.link] = url }
        string.append(NSAttributedString(string: text, attributes: attributes))
    }

    /// Leaves room for a picture, which is centred on the capital letters.
    @discardableResult
    private mutating func picture(
        _ url: String, _ size: CGSize, _ effects: UInt32 = 0, _ margin: CGSize = .zero
    ) -> NSTextAttachment {
        let room = NSTextAttachment()
        pictures.append(Picture(
            at: string.length, url: url, effects: effects, size: size, margin: margin, room: room))
        room.image = UIImage()
        room.bounds = centred(size)
        string.append(NSAttributedString(attachment: room))
        return room
    }

    /// Where a picture is, from the baseline.
    private func centred(_ size: CGSize) -> CGRect {
        let below = ((size.height - font.capHeight) / 2).rounded()
        return CGRect(x: 0, y: -below, width: size.width, height: size.height)
    }

    private func nameColor(_ rgb: UInt32?) -> UIColor {
        rgb.map { preferences.nameColor($0, on: \.background) } ?? muted
    }
}

/// Lays out the rows of a channel in the background, and hands them to the
/// main thread in order.
final class Layouter: ChannelListener, @unchecked Sendable {
    enum Step {
        case connection(Connection)
        case history(History)
        case cards(Cards)
        /// Whether the user moderates the channel.
        case moderates(Bool)
        /// Somebody mentioned the user.
        case mentioned
        case all([LaidRow])
        case update(added: [(Int, LaidRow)], changed: [(Int, LaidRow)], dropped: Int)
    }

    /// Called on the main thread. To be set before the main thread is free.
    @MainActor var deliver: (Step) -> Void = { _ in }
    /// Everything below is only used on it.
    private let queue = DispatchQueue(label: "purrly.layout", qos: .userInitiated)
    private var rows: [Row] = []
    /// `nil` until it is known how wide the list is: nothing is laid out before.
    private var size: (width: CGFloat, look: Look)?
    private var observer: (any NSObjectProtocol)?
    /// For `newest`, which counts the calls of `set`.
    private let lock = NSLock()
    private var newest = 0

    init() {
        observer = NotificationCenter.default.addObserver(forName: Previews.changed, object: nil, queue: nil) { [weak self] in
            if let url = $0.object as? String { self?.previewChanged(url) }
        }
    }

    deinit { observer.map(NotificationCenter.default.removeObserver) }

    func set(width: CGFloat, look: Look) {
        let number = lock.withLock {
            newest += 1
            return newest
        }
        queue.async { [self] in
            // Such as while a colour is being chosen: only the last one counts.
            guard lock.withLock({ number == newest }) else { return }
            if let size, size == (width, look) { return }
            size = (width, look)
            send(.all(rows.map { LaidRow($0, width: width, look: look) }))
        }
    }

    /// Lays out the rows with this link again.
    private func previewChanged(_ url: String) {
        queue.async { [self] in
            guard let size else { return }
            let changed = rows.enumerated().filter { _, row in
                row.parts.contains { if case .link(_, url, _) = $0 { true } else { false } }
            }
            guard !changed.isEmpty else { return }
            let laid = changed.map { ($0.offset, LaidRow($0.element, width: size.width, look: size.look)) }
            send(.update(added: [], changed: laid, dropped: 0))
        }
    }

    /// The messages that mention the user, also while none are laid out.
    func mentions() async -> [Row] {
        await withCheckedContinuation { done in
            queue.async { [self] in done.resume(returning: rows.filter { $0.mentionsMe && !$0.own }) }
        }
    }

    func changed(update: Update) {
        // Waits, so that a chat faster than the phone gets bigger updates
        // instead of ever more waiting ones.
        queue.sync { take(update) }
    }

    private func take(_ update: Update) {
        for added in update.added { rows.insert(added.row, at: Int(added.index)) }
        for changed in update.changed { rows[Int(changed.index)] = changed.row }
        rows.removeFirst(Int(update.dropped))
        if let size, !update.added.isEmpty || !update.changed.isEmpty || update.dropped > 0 {
            let lay = { (changed: Changed) in
                (Int(changed.index), LaidRow(changed.row, width: size.width, look: size.look))
            }
            send(.update(added: update.added.map(lay), changed: update.changed.map(lay), dropped: Int(update.dropped)))
        }
        if update.mentioned { send(.mentioned) }
        if let connection = update.connection { send(.connection(connection)) }
        if let history = update.history { send(.history(history)) }
        if let cards = update.cards { send(.cards(cards)) }
        if let moderates = update.moderates { send(.moderates(moderates)) }
    }

    private func send(_ step: Step) {
        DispatchQueue.main.async { self.deliver(step) }
    }
}
