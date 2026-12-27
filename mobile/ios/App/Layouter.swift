import UIKit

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
    let height: CGFloat
    private(set) var pictures: [Picture] = []
    /// The colour of the stripe at its side.
    let stripe: UIColor?
    private let storage: NSTextStorage
    private let layout = NSLayoutManager()
    private let container: NSTextContainer
    private static let padding = CGPoint(x: 4, y: 4)

    init(_ row: Row, width: CGFloat, fontSize: CGFloat) {
        self.row = row
        var text = RowText(fontSize: fontSize)
        text.add(row)
        stripe = text.stripe
        storage = NSTextStorage(attributedString: text.string)
        let size = CGSize(width: max(1, width - 2 * Self.padding.x), height: .greatestFiniteMagnitude)
        container = NSTextContainer(size: size)
        container.lineFragmentPadding = 0
        layout.addTextContainer(container)
        storage.addLayoutManager(layout)
        layout.ensureLayout(for: container)
        height = ceil(layout.usedRect(for: container).height) + 2 * Self.padding.y
        for picture in text.pictures {
            let glyph = layout.glyphIndexForCharacter(at: picture.at)
            let line = layout.lineFragmentRect(forGlyphAt: glyph, effectiveRange: nil)
            let place = layout.location(forGlyphAt: glyph)
            // `place` is the lower left corner of the room, not on the baseline.
            // An emote and those over it are centred on each other.
            let room = picture.room.bounds.size, size = picture.size
            let origin = CGPoint(
                x: Self.padding.x + line.minX + place.x + (room.width - size.width) / 2,
                y: Self.padding.y + line.minY + place.y - (room.height + size.height) / 2)
            let frame = CGRect(origin: origin, size: size)
                .insetBy(dx: -picture.margin.width, dy: -picture.margin.height)
            pictures.append(Picture(url: picture.url, effects: picture.effects, frame: frame))
        }
    }

    func draw() {
        layout.drawGlyphs(forGlyphRange: layout.glyphRange(for: container), at: Self.padding)
    }

    func link(at point: CGPoint) -> URL? {
        let point = CGPoint(x: point.x - Self.padding.x, y: point.y - Self.padding.y)
        let glyph = layout.glyphIndex(for: point, in: container)
        let bounds = layout.boundingRect(forGlyphRange: NSRange(location: glyph, length: 1), in: container)
        guard bounds.insetBy(dx: -8, dy: -4).contains(point) else { return nil }
        let index = layout.characterIndexForGlyph(at: glyph)
        return storage.attribute(RowText.link, at: index, effectiveRange: nil) as? URL
    }
}

/// The text of a row, with room for its pictures.
private struct RowText {
    static let link = NSAttributedString.Key("purrly.link")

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
    var stripe: UIColor?
    private let font: UIFont, bold: UIFont, small: UIFont
    private let emoteHeight: CGFloat

    init(fontSize: CGFloat) {
        font = .systemFont(ofSize: fontSize)
        bold = .boldSystemFont(ofSize: fontSize)
        small = .systemFont(ofSize: fontSize * 0.85)
        emoteHeight = (fontSize * 28 / 15).rounded()
    }

    mutating func add(_ row: Row) {
        if let reply = row.reply { add("↪\u{FE0E} \(reply.name): \(shortened(reply.text))\n", small, .secondaryLabel) }
        var color = UIColor.label
        switch row.kind {
        case .notice: color = .secondaryLabel
        case .event(let text, let raid):
            stripe = raid ? .systemOrange : .systemPurple
            add(text + (row.text.isEmpty ? "" : "\n"), small, .secondaryLabel)
            if row.text.isEmpty { return }
        case .announcement(let name):
            stripe = announcementColor(name)
        case .action: color = nameColor(row.color)
        case .message: break
        }
        if row.kind != .notice {
            let side = (font.pointSize * 1.2).rounded()
            for badge in row.badges {
                picture(badge, CGSize(width: side, height: side))
                add(" ", small, color)
            }
            add(row.name + (row.kind == .action ? " " : ": "), bold, nameColor(row.color))
        }
        add(row.parts, color)
    }

    private mutating func add(_ parts: [Part], _ color: UIColor) {
        // Where the last emote is, for overlays.
        var last: (at: Int, room: NSTextAttachment)?
        for part in parts {
            switch part {
            case .text(let text):
                add(text, font, color)
                if !text.allSatisfy(\.isWhitespace) { last = nil }
            case .link(let text, let url):
                add(text, font, .link, url: URL(string: url))
                last = nil
            case .mention(let text, _, let mentioned):
                add(text, bold, mentioned == nil ? color : nameColor(mentioned))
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

    private func shortened(_ text: String) -> String {
        text.count > 80 ? text.prefix(80) + "…" : text
    }
}

private func announcementColor(_ name: String) -> UIColor {
    switch name {
    case "BLUE": .systemBlue
    case "GREEN": .systemGreen
    case "ORANGE": .systemOrange
    default: .systemPurple
    }
}

/// The colour of a name, made readable on the background.
private func nameColor(_ rgb: UInt32?) -> UIColor {
    guard let rgb else { return .secondaryLabel }
    let parts = [16, 8, 0].map { CGFloat(rgb >> $0 & 255) / 255 }
    func luminance(_ c: [CGFloat]) -> CGFloat {
        let l = c.map { $0 <= 0.04045 ? $0 / 12.92 : pow(($0 + 0.055) / 1.055, 2.4) }
        return 0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2]
    }
    /// Mixed with white or black until the contrast is 4.5.
    func readable(dark: Bool) -> UIColor {
        for step in 0...20 {
            let mix = CGFloat(step) / 20
            let c = parts.map { $0 + ((dark ? 1 : 0) - $0) * mix }
            let l = luminance(c)
            if dark ? (l + 0.05) / 0.05 >= 4.5 : 1.05 / (l + 0.05) >= 4.5 {
                return UIColor(red: c[0], green: c[1], blue: c[2], alpha: 1)
            }
        }
        return .label
    }
    let onDark = readable(dark: true), onLight = readable(dark: false)
    return UIColor { $0.userInterfaceStyle == .dark ? onDark : onLight }
}

/// Lays out the rows of a channel in the background, and hands them to the
/// main thread in order.
final class Layouter: ChannelListener, @unchecked Sendable {
    enum Step {
        case connection(Connection)
        case history(History)
        case all([LaidRow])
        case update(added: [(Int, LaidRow)], changed: [(Int, LaidRow)], dropped: Int)
    }

    /// Called on the main thread. To be set before the main thread is free.
    @MainActor var deliver: (Step) -> Void = { _ in }
    /// Everything below is only used on it.
    private let queue = DispatchQueue(label: "purrly.layout", qos: .userInitiated)
    private var rows: [Row] = []
    /// `nil` until it is known how wide the list is: nothing is laid out before.
    private var size: (width: CGFloat, font: CGFloat)?

    func set(width: CGFloat, fontSize: CGFloat) {
        queue.async { [self] in
            if let size, size == (width, fontSize) { return }
            size = (width, fontSize)
            send(.all(rows.map { LaidRow($0, width: width, fontSize: fontSize) }))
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
                (Int(changed.index), LaidRow(changed.row, width: size.width, fontSize: size.font))
            }
            send(.update(added: update.added.map(lay), changed: update.changed.map(lay), dropped: Int(update.dropped)))
        }
        if let connection = update.connection { send(.connection(connection)) }
        if let history = update.history { send(.history(history)) }
    }

    private func send(_ step: Step) {
        DispatchQueue.main.async { self.deliver(step) }
    }
}
