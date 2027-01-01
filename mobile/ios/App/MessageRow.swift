import SwiftUI

extension Look {
    /// Like that of the chat, following the text size of the phone.
    @MainActor static func scaled(_ preferences: Preferences) -> Look {
        Look(preferences: preferences, fontSize: UIFontMetrics(forTextStyle: .subheadline).scaledValue(for: preferences.fontSize))
    }

    /// Of the messages in a sheet, where links have no previews.
    @MainActor static func sheet(_ preferences: Preferences) -> Look {
        var values = preferences
        (values.previewsImages, values.previewsClips, values.lines) = (false, false, false)
        return scaled(values)
    }
}

/// A message laid out like those of the chat.
struct MessageRow: UIViewRepresentable {
    let row: Row
    let look: Look
    /// `nil` for the one that it has in the chat, `odd` or not.
    let background: KeyPath<ThemeColors, UInt32>?
    var odd = false
    /// In a thread, where taps and long presses do what they do in the chat.
    var thread: ThreadActions?
    /// Counts the changes of previews, to lay out again after one.
    var previews = 0
    /// At most so many, or all of them if that is 0.
    var lines = 0
    var isCut = Binding.constant(false)

    func makeUIView(context: Context) -> MessageRowView { MessageRowView() }

    func updateUIView(_ view: MessageRowView, context: Context) {
        view.told = { if isCut.wrappedValue != $0 { isCut.wrappedValue = $0 } }
        view.background = background
        view.odd = odd
        view.thread = thread
        view.set(row, look: look, lines: lines, previews: previews)
    }

    func sizeThatFits(_ size: ProposedViewSize, uiView: MessageRowView, context: Context) -> CGSize? {
        guard let width = size.width, width.isFinite, width > 0 else { return nil }
        return CGSize(width: width, height: uiView.height(for: width))
    }
}

final class MessageRowView: UIView, UIContextMenuInteractionDelegate {
    /// Told whether there was no room for all of the text.
    var told: (Bool) -> Void = { _ in }
    var background: KeyPath<ThemeColors, UInt32>?
    var odd = false
    var thread: ThreadActions? {
        didSet {
            if thread != nil, interactions.isEmpty { addInteraction(UIContextMenuInteraction(delegate: self)) }
        }
    }
    private let cell = MessageCell()
    private var content: (row: Row, look: Look, lines: Int, previews: Int)?
    private var laid: (row: LaidRow, width: CGFloat)?
    private var shown: LaidRow?
    private var link: CADisplayLink?

    init() {
        super.init(frame: .zero)
        addSubview(cell)
        addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tapped)))
        NotificationCenter.default.addObserver(self, selector: #selector(pictureLoaded), name: Pictures.loaded, object: nil)
    }

    required init?(coder: NSCoder) { nil }

    func set(_ row: Row, look: Look, lines: Int, previews: Int) {
        if let content, content == (row, look, lines, previews) { return }
        content = (row, look, lines, previews)
        laid = nil
        setNeedsLayout()
    }

    func height(for width: CGFloat) -> CGFloat { lay(width)?.height ?? 0 }

    private func lay(_ width: CGFloat) -> LaidRow? {
        if let laid, laid.width == width { return laid.row }
        guard let content, width > 0 else { return nil }
        let row = LaidRow(content.row, width: width, look: content.look, lines: content.lines)
        laid = (row, width)
        return row
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard let row = lay(bounds.width) else { return }
        cell.frame = CGRect(x: 0, y: 0, width: bounds.width, height: row.height)
        guard row !== shown else { return cell.setOdd(odd) }
        shown = row
        cell.show(row, odd: odd, background: background.map { row.preferences.color($0) })
        // Not while the views are laid out.
        DispatchQueue.main.async { [weak self] in
            if let self, row === shown { told(row.isCut) }
        }
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        link?.invalidate()
        link = nil
        guard window != nil else { return }
        let link = CADisplayLink(target: Weak(self), selector: #selector(Weak.step))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 15, maximum: 30, preferred: 30)
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    @objc private func pictureLoaded() { cell.findPictures() }

    @objc private func tapped(_ tap: UITapGestureRecognizer) {
        guard let shown else { return }
        let point = tap.location(in: cell)
        if let thread {
            _ = thread.chat.tap(shown, at: point, in: window, thread: thread)
        } else if let url = shown.link(at: point) {
            UIApplication.shared.open(url)
        }
    }

    func contextMenuInteraction(
        _ interaction: UIContextMenuInteraction, configurationForMenuAtLocation location: CGPoint
    ) -> UIContextMenuConfiguration? {
        guard let thread, let row = content?.row else { return nil }
        return thread.chat.menu(for: row, in: window, thread: thread)
    }

    /// The display link would keep the view alive.
    private final class Weak: NSObject {
        weak var view: MessageRowView?
        init(_ view: MessageRowView) { self.view = view }
        @MainActor @objc func step() {
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            view?.cell.step(Pictures.now)
            CATransaction.commit()
        }
    }
}
