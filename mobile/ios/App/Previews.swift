import ImageIO
import UIKit

/// What is known about the links in messages. Used from several threads.
final class Previews: @unchecked Sendable {
    static let shared = Previews()
    /// Posted when a link is to be shown in another way. The object is its address.
    static let changed = Notification.Name("purrly.preview")

    enum State {
        case loading
        /// `nil` when there is nothing to show.
        case known(LinkPreview?)
        case failed(Date)
    }

    private let lock = NSLock()
    private var states: [String: State] = [:]
    /// The links that the user tapped to see.
    private var asked: Set<String> = []

    func state(_ url: String, maxSize: Int) -> State? {
        lock.withLock { states[Self.key(url, maxSize)] }
    }

    func isAsked(_ url: String) -> Bool { lock.withLock { asked.contains(url) } }

    /// The user wants to see them.
    func ask(_ urls: [String]) {
        lock.withLock { asked.formUnion(urls) }
        for url in urls { NotificationCenter.default.post(name: Self.changed, object: url) }
    }

    /// What was looked up is looked up again.
    func clear() {
        lock.withLock { states.removeAll() }
    }

    /// Its file is gone: the system may empty the cache. So it is looked up again.
    func forget(_ url: String) {
        lock.withLock {
            states = states.filter { key, state in
                if case .known = state { !key.hasSuffix(" \(url)") } else { true }
            }
        }
        NotificationCenter.default.post(name: Self.changed, object: url)
    }

    /// Unless that was done already.
    func load(_ url: String, maxSize: Int) {
        let key = Self.key(url, maxSize)
        let starts = lock.withLock {
            switch states[key] {
            case .loading, .known: return false
            case .failed(let at) where -at.timeIntervalSinceNow < 30: return false
            default:
                if states.count > 2000 { states.removeAll() }
                states[key] = .loading
                return true
            }
        }
        guard starts else { return }
        Task {
            let state: State
            do { state = .known(try await client.preview(url: url, maxMegabytes: UInt32(maxSize))) }
            catch { state = .failed(.now) }
            lock.withLock { states[key] = state }
            NotificationCenter.default.post(name: Self.changed, object: url)
        }
    }

    /// Another limit may give another answer.
    private static func key(_ url: String, _ maxSize: Int) -> String { "\(maxSize) \(url)" }
}

/// Something below the text of a message, for its links.
struct PreviewBlock {
    enum Kind {
        /// Loads the previews of these links after a tap.
        case button([String])
        case note(String)
        case image(file: String)
        case clip(ClipCard)
    }

    let kind: Kind
    /// The address of the link that it is shown for.
    let link: String?
    let frame: CGRect

    /// Where a tap leads.
    var url: URL? { link.flatMap(URL.init(string:)) }

    static let clipHeight: CGFloat = 64
    private static let space: CGFloat = 5

    /// The blocks for `row`, from `top` on, and the links that are to be looked up.
    static func blocks(
        for row: Row, _ preferences: Preferences, left: CGFloat, top: CGFloat, width: CGFloat
    ) -> (blocks: [PreviewBlock], links: [String]) {
        // A notice may quote a deleted message.
        guard row.kind != .notice, !row.deleted else { return ([], []) }
        var links: [(url: String, clip: Bool)] = []
        for case .link(_, let url, let clip) in row.parts
        where (clip ? preferences.previewsClips : preferences.previewsImages) && !links.contains(where: { $0.url == url }) {
            links.append((url, clip))
        }
        guard !links.isEmpty else { return ([], []) }
        var blocks: [PreviewBlock] = [], y = top
        func add(_ kind: Kind, _ link: String?, _ size: CGSize) {
            y += space
            blocks.append(PreviewBlock(kind: kind, link: link, frame: CGRect(origin: CGPoint(x: left, y: y), size: size)))
            y += size.height
        }
        let previews = Previews.shared, urls = links.map(\.url)
        let line = CGSize(width: width, height: 20)
        if preferences.previewsOnTap, !urls.allSatisfy(previews.isAsked) {
            add(.button(urls), nil, CGSize(width: min(width, 130), height: 32))
            return (blocks, [])
        }
        var loading = false, hasImage = false
        for link in links where link.clip || !hasImage {
            switch previews.state(link.url, maxSize: preferences.maxImageSize) {
            case nil, .loading: loading = true
            case .failed, .known(nil): break
            case .known(.clip(let clip)):
                add(.clip(clip), link.url, CGSize(width: width, height: clipHeight))
            case .known(.tooLarge(let bytes)):
                let limit = preferences.maxImageSize
                // Rounded up, so that it never reads like the limit.
                let size = bytes.map { (Double($0) / 1_048_576 * 10).rounded(.up) / 10 }
                let text = size.map { String(localized: "Image not shown: \($0.formatted()) MB, limit \(limit) MB") }
                add(.note(text ?? String(localized: "Image not shown: over the limit of \(limit) MB")), link.url, line)
                hasImage = true
            case .known(.image(let file, let wide, let high)):
                let (wide, high) = (CGFloat(wide), CGFloat(high))
                let scale = min(1, min(width, 300) / wide, 250 / high)
                add(.image(file: file), link.url, CGSize(width: max(1, wide * scale), height: max(1, high * scale)))
                hasImage = true
            }
        }
        // Who tapped waits for an answer.
        if preferences.previewsOnTap, blocks.isEmpty {
            add(.note(loading ? String(localized: "Loading preview…") : String(localized: "No preview available")), nil, line)
        }
        return (blocks, urls)
    }
}

/// Shows a block.
final class PreviewView: UIView {
    private let picture = UIImageView()
    private let label = UILabel()
    private var file: String?

    private static let images: NSCache<NSString, UIImage> = {
        let cache = NSCache<NSString, UIImage>()
        cache.totalCostLimit = 24 * 1024 * 1024
        return cache
    }()

    override init(frame: CGRect) {
        super.init(frame: frame)
        clipsToBounds = true
        picture.contentMode = .scaleAspectFill
        picture.clipsToBounds = true
        addSubview(picture)
        addSubview(label)
    }

    required init?(coder: NSCoder) { nil }

    func show(_ block: PreviewBlock, _ preferences: Preferences) {
        frame = block.frame
        var file: String?
        let text = preferences.color(\.text), muted = preferences.color(\.muted), field = preferences.color(\.field)
        label.numberOfLines = 1
        label.textAlignment = .natural
        label.font = .preferredFont(forTextStyle: .footnote)
        label.textColor = muted
        label.frame = bounds
        picture.frame = .zero
        backgroundColor = .clear
        layer.cornerRadius = 8
        switch block.kind {
        case .button:
            label.text = String(localized: "Show preview")
            label.textAlignment = .center
            label.textColor = text
            backgroundColor = field
            layer.cornerRadius = bounds.height / 2
        case .note(let note):
            label.text = note
            layer.cornerRadius = 0
        case .image(let image):
            label.text = nil
            file = image
            picture.frame = bounds
            backgroundColor = field
        case .clip(let clip):
            file = clip.picture
            backgroundColor = field
            let wide = (bounds.height * 16 / 9).rounded()
            picture.frame = CGRect(x: 0, y: 0, width: wide, height: bounds.height)
            label.frame = CGRect(x: wide + 8, y: 4, width: max(0, bounds.width - wide - 16), height: bounds.height - 8)
            label.numberOfLines = 3
            let small = UIFont.preferredFont(forTextStyle: .caption2)
            let content = NSMutableAttributedString(string: clip.title, attributes: [
                .font: UIFont.boldSystemFont(ofSize: small.pointSize + 1), .foregroundColor: text,
            ])
            let where_ = [clip.channel, clip.game].filter { !$0.isEmpty }.joined(separator: " · ")
            let views = Int(clip.views).formatted(.number.notation(.compactName))
            let about = String(localized: "\(views) views · \(clip.creator) · \(clip.date)")
            content.append(NSAttributedString(
                string: "\n\(where_)\n\(about)", attributes: [.font: small, .foregroundColor: muted]))
            // Each on a line of its own, cut off where it ends.
            let style = NSMutableParagraphStyle()
            style.lineBreakMode = .byTruncatingTail
            content.addAttribute(.paragraphStyle, value: style, range: NSRange(location: 0, length: content.length))
            label.attributedText = content
        }
        load(file, for: block.link)
    }

    private func load(_ file: String?, for link: String?) {
        guard file != self.file || picture.image == nil else { return }
        self.file = file
        picture.image = nil
        guard let file else { return }
        let side = max(picture.bounds.width, picture.bounds.height) * traitCollection.displayScale
        let key = "\(Int(side)) \(file)" as NSString
        if let image = Self.images.object(forKey: key) {
            picture.image = image
            return
        }
        Task { [weak self] in
            let image = await Task.detached(priority: .userInitiated) { Self.decode(file, side) }.value
            guard let image else {
                if let link, !FileManager.default.fileExists(atPath: file) { Previews.shared.forget(link) }
                return
            }
            Self.images.setObject(image, forKey: key, cost: (image.cgImage?.bytesPerRow ?? 0) * (image.cgImage?.height ?? 0))
            if self?.file == file { self?.picture.image = image }
        }
    }

    /// Slow. No larger than needed, and of animations only the first picture.
    private nonisolated static func decode(_ file: String, _ side: CGFloat) -> UIImage? {
        let options = [kCGImageSourceShouldCache: false] as CFDictionary
        let small = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: side,
            kCGImageSourceShouldCacheImmediately: true,
        ] as CFDictionary
        guard let source = CGImageSourceCreateWithURL(URL(filePath: file) as CFURL, options),
              let image = CGImageSourceCreateThumbnailAtIndex(source, 0, small)
        else { return nil }
        return UIImage(cgImage: image)
    }
}
