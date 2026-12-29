import SwiftUI

extension Look {
    /// Of the messages in a sheet, where links have no previews.
    @MainActor static func sheet(_ preferences: Preferences) -> Look {
        var values = preferences
        (values.previewsImages, values.previewsClips, values.lines) = (false, false, false)
        return Look(
            preferences: values, fontSize: UIFontMetrics(forTextStyle: .subheadline).scaledValue(for: values.fontSize))
    }
}

/// A message laid out like those of the chat.
struct MessageRow: UIViewRepresentable {
    let row: Row
    let look: Look
    let background: KeyPath<ThemeColors, UInt32>
    /// At most so many, or all of them if that is 0.
    var lines = 0
    var isCut = Binding.constant(false)

    func makeUIView(context: Context) -> MessageRowView { MessageRowView() }

    func updateUIView(_ view: MessageRowView, context: Context) {
        view.told = { if isCut.wrappedValue != $0 { isCut.wrappedValue = $0 } }
        view.background = background
        view.set(row, look: look, lines: lines)
    }

    func sizeThatFits(_ size: ProposedViewSize, uiView: MessageRowView, context: Context) -> CGSize? {
        guard let width = size.width, width.isFinite, width > 0 else { return nil }
        return CGSize(width: width, height: uiView.height(for: width))
    }
}

final class MessageRowView: UIView {
    /// Told whether there was no room for all of the text.
    var told: (Bool) -> Void = { _ in }
    var background: KeyPath<ThemeColors, UInt32> = \.background
    private let cell = MessageCell()
    private var content: (row: Row, look: Look, lines: Int)?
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

    func set(_ row: Row, look: Look, lines: Int) {
        if let content, content == (row, look, lines) { return }
        content = (row, look, lines)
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
        guard row !== shown else { return }
        shown = row
        cell.show(row, odd: false, background: row.preferences.color(background))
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
        if let url = shown?.link(at: tap.location(in: cell)) { UIApplication.shared.open(url) }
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
