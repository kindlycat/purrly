import Combine
import SwiftUI
import UIKit

/// The list of messages. Follows the newest one unless the user scrolls up.
/// Swiping it sideways changes to the next tab.
final class ChatList: UIView, UICollectionViewDataSource, UICollectionViewDelegate {
    enum Part { case added, changed, dropped }

    private let chat: Chat
    private let tabs: Tabs
    private let stack = Stack()
    private let list: UICollectionView
    private let cards: UIHostingController<ListCards>
    private var link: CADisplayLink?
    private var preferences: AnyCancellable?
    /// Whether the list is moved by us, and not by the user.
    private var moves = false
    /// The lists of the tabs next to this one, by the step to them, while they
    /// are swiped into view.
    private var beside: [Int: ChatList] = [:]
    /// Whether it slides to where a swipe leads.
    private var slides = false

    init(chat: Chat, tabs: Tabs) {
        self.chat = chat
        self.tabs = tabs
        list = UICollectionView(frame: .zero, collectionViewLayout: stack)
        cards = UIHostingController(rootView: ListCards(chat: chat))
        super.init(frame: .zero)
        stack.heights = { [unowned chat] in chat.rows.map(\.height) }
        list.dataSource = self
        list.delegate = self
        list.alwaysBounceVertical = true
        list.keyboardDismissMode = .interactive
        list.register(MessageCell.self, forCellWithReuseIdentifier: "message")
        list.addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tapped)))
        addSubview(list)
        // As high as the cards, so that touches below them reach the list.
        cards.sizingOptions = .intrinsicContentSize
        cards.safeAreaRegions = []
        cards.view.backgroundColor = .clear
        cards.view.translatesAutoresizingMaskIntoConstraints = false
        addSubview(cards.view)
        NSLayoutConstraint.activate([
            cards.view.topAnchor.constraint(equalTo: topAnchor),
            cards.view.leadingAnchor.constraint(equalTo: leadingAnchor),
            cards.view.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
        clipsToBounds = true
        let swipe = UIPanGestureRecognizer(target: self, action: #selector(swiped))
        swipe.maximumNumberOfTouches = 1
        addGestureRecognizer(swipe)
        chat.list = self
        chat.scrolledUp = false
        NotificationCenter.default.addObserver(self, selector: #selector(pictureLoaded), name: Pictures.loaded, object: nil)
        // Told before it has changed, so not at once.
        preferences = PreferencesModel.shared.$values.receive(on: DispatchQueue.main).sink { [weak self] values in
            MainActor.assumeIsolated {
                self?.list.backgroundColor = values.color(\.background)
                self?.backgroundColor = values.color(\.background)
                self?.setNeedsLayout()
            }
        }
        list.backgroundColor = PreferencesModel.shared.values.color(\.background)
        backgroundColor = list.backgroundColor
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self]) { (list: ChatList, _) in list.setNeedsLayout() }
    }

    required init?(coder: NSCoder) { nil }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard bounds.width > 0 else { return }
        let follows = !chat.scrolledUp
        moves = true
        defer { moves = false }
        list.frame = bounds
        let hasRoom = bounds.height >= 240
        // Not at once, as with `scrolledUp`.
        DispatchQueue.main.async { [chat] in
            if chat.hasRoom != hasRoom { chat.hasRoom = hasRoom }
        }
        let preferences = PreferencesModel.shared.values
        // Follows the text size of the phone, too.
        let fontSize = UIFontMetrics(forTextStyle: .subheadline)
            .scaledValue(for: preferences.fontSize, compatibleWith: traitCollection)
        let look = Look(preferences: preferences, fontSize: fontSize)
        // Those next to it too, to be there when they are swiped into view.
        for chat in [chat, tabs.neighbor(of: chat, by: 1), tabs.neighbor(of: chat, by: -1)] {
            chat?.layouter.set(width: bounds.width, look: look)
        }
        if follows { scrollToEnd() }
        for (step, list) in beside { place(list, step) }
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

    /// Lets the user scroll the first message out from under the cards. No message
    /// moves when they come and go.
    func leaveTopSpace() {
        guard chat.scrolledUp else { return scrollToEnd() }
        let moved = moves
        moves = true
        defer { moves = moved }
        let place = list.contentOffset.y
        list.contentInset.top = chat.topSpace
        list.contentOffset.y = max(-list.adjustedContentInset.top, place)
    }

    // MARK: Changes

    func reload() {
        keepPlace {
            list.reloadData()
        }
    }

    /// Applies an update; `apply` makes the change to the rows that is named.
    func update(added: [Int], changed: [Int], dropped: Int, apply: @escaping (Part) -> Void) {
        defer {
            // Rows between others make those below them odd or even.
            for index in list.indexPathsForVisibleItems where index.item < chat.rows.count {
                (list.cellForItem(at: index) as? MessageCell)?.setOdd(chat.isOdd(index.item))
            }
        }
        keepPlace {
            // One by one is slower for many rows, such as the history.
            if added.count + dropped > 100 {
                apply(.added)
                apply(.changed)
                apply(.dropped)
                return list.reloadData()
            }
            if !added.isEmpty {
                list.performBatchUpdates {
                    apply(.added)
                    list.insertItems(at: added.map { IndexPath(item: $0, section: 0) })
                }
            }
            if !changed.isEmpty {
                apply(.changed)
                stack.invalidateLayout()
                for index in changed {
                    let cell = list.cellForItem(at: IndexPath(item: index, section: 0)) as? MessageCell
                    cell?.show(chat.rows[index], odd: chat.isOdd(index))
                }
            }
            if dropped > 0 {
                list.performBatchUpdates {
                    apply(.dropped)
                    list.deleteItems(at: (0..<dropped).map { IndexPath(item: $0, section: 0) })
                }
            }
        }
    }

    /// Runs `change`, after which the newest message is shown if it was before,
    /// or else the one that was at the top is where it was.
    private func keepPlace(_ change: () -> Void) {
        moves = true
        defer { moves = false }
        UIView.performWithoutAnimation {
            guard chat.scrolledUp, let top = list.indexPathsForVisibleItems.min(), top.item < chat.rows.count else {
                change()
                return scrollToEnd()
            }
            let key = chat.rows[top.item].row.key
            let before = stack.top(of: top.item)
            change()
            list.layoutIfNeeded()
            guard let now = chat.rows.firstIndex(where: { $0.row.key == key }) else { return }
            let moved = stack.top(of: now) - before
            // Setting it always would stop a list that is being scrolled.
            if moved != 0 { list.contentOffset.y += moved }
        }
    }

    func scrollToEnd() {
        let moved = moves
        moves = true
        defer { moves = moved }
        list.layoutIfNeeded()
        let end = list.contentSize.height + list.adjustedContentInset.bottom - list.bounds.height
        // Messages that do not fill the list would be moved down by it.
        list.contentInset.top = end > 0 ? chat.topSpace : 0
        list.contentOffset.y = max(-list.adjustedContentInset.top, end)
        chat.scrolledUp = false
    }

    func scrollViewDidScroll(_ scroll: UIScrollView) {
        // Not when the list moves by itself. VoiceOver and Switch Control scroll
        // it without a touch.
        let assisted = UIAccessibility.isVoiceOverRunning || UIAccessibility.isSwitchControlRunning
        guard scroll.isTracking || scroll.isDecelerating || (assisted && !moves) else { return }
        let below = scroll.contentSize.height + scroll.adjustedContentInset.bottom - scroll.bounds.maxY
        chat.scrolledUp = below > 40
    }

    /// After a tap on the status bar, which is no scrolling by touch either.
    func scrollViewShouldScrollToTop(_ scroll: UIScrollView) -> Bool {
        let insets = scroll.adjustedContentInset
        chat.scrolledUp = scroll.contentSize.height + insets.top + insets.bottom - scroll.bounds.height > 40
        return true
    }

    // MARK: Swiping

    /// The list for `chat`: the one that was swiped into view, if there is one.
    static func shown(for chat: Chat, _ tabs: Tabs) -> ChatList {
        guard let list = chat.list, list.superview is ChatList else { return ChatList(chat: chat, tabs: tabs) }
        list.removeFromSuperview()
        list.isUserInteractionEnabled = true
        return list
    }

    override func gestureRecognizerShouldBegin(_ gesture: UIGestureRecognizer) -> Bool {
        guard let swipe = gesture as? UIPanGestureRecognizer, swipe.view === self else { return true }
        let speed = swipe.velocity(in: self)
        return !slides && abs(speed.x) > abs(speed.y) * 1.5
    }

    @objc private func swiped(_ swipe: UIPanGestureRecognizer) {
        // Without a jump by how far the finger moved until it was a swipe.
        if swipe.state == .began { swipe.setTranslation(.zero, in: self) }
        let moved = swipe.translation(in: self).x, speed = swipe.velocity(in: self).x
        let step = moved < 0 ? 1 : -1
        let next = tabs.neighbor(of: chat, by: step)
        // Hardly moves where there is no other tab.
        let offset = next == nil ? moved / 5 : moved
        switch swipe.state {
        case .began, .changed:
            if let next, moved != 0 { show(next, step) }
            move(to: offset)
        case .ended:
            // Where it would come to rest: a quick swipe may be short.
            let rest = moved + speed * 0.2
            if let next, rest * moved > 0, abs(rest) > bounds.width / 2 {
                show(next, step)
                slide(from: offset, to: -bounds.width * CGFloat(step), speed: speed) { [self] in open(next) }
                tabs.coming = next.id
            } else {
                slide(from: offset, to: 0, speed: speed) { [self] in removeBeside() }
            }
        case .cancelled, .failed:
            slide(from: offset, to: 0, speed: 0) { [self] in removeBeside() }
        default: break
        }
    }

    /// Shows the list of another tab at the side that it is at.
    private func show(_ chat: Chat, _ step: Int) {
        if let list = beside[step] {
            if list.chat === chat { return }
            list.removeFromSuperview()
        }
        let list = ChatList(chat: chat, tabs: tabs)
        beside[step] = list
        // Not to be swiped itself while it still slides.
        list.isUserInteractionEnabled = false
        addSubview(list)
        place(list, step)
        list.layoutIfNeeded()
    }

    private func place(_ list: ChatList, _ step: Int) {
        // By now it may be shown as the list of its tab.
        if list.superview === self { list.frame = bounds.offsetBy(dx: bounds.width * CGFloat(step), dy: 0) }
    }

    private func removeBeside() {
        for list in beside.values where list.superview === self { list.removeFromSuperview() }
        beside = [:]
    }

    /// Selects the tab that was swiped into view. Only now, as making its views
    /// takes a moment, in which nothing would move.
    private func open(_ next: Chat) {
        tabs.coming = nil
        // Another one may have been chosen meanwhile, or this one closed.
        if tabs.selected == chat.id, tabs.chats.contains(where: { $0 === next }) {
            tabs.selected = next.id
        } else {
            move(to: 0)
            removeBeside()
        }
    }

    /// Moves what is shown without changing its frame, which the layout sets.
    private func move(to offset: CGFloat) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        layer.sublayerTransform = CATransform3DMakeTranslation(offset, 0, 0)
        CATransaction.commit()
    }

    /// Lets what is shown slide on as fast as the finger moved it.
    private func slide(from offset: CGFloat, to end: CGFloat, speed: CGFloat, done: @escaping () -> Void) {
        slides = true
        move(to: end)
        CATransaction.begin()
        CATransaction.setCompletionBlock { [self] in
            slides = false
            done()
        }
        let slide = CABasicAnimation(keyPath: "sublayerTransform.translation.x")
        slide.fromValue = offset
        slide.toValue = end
        // This curve starts 1.7 times as fast as it is on average.
        let towards = (end - offset) * speed > 0
        slide.duration = towards ? min(max(1.7 * (end - offset) / speed, 0.15), 0.3) : 0.3
        slide.timingFunction = CAMediaTimingFunction(name: .easeOut)
        slide.preferredFrameRateRange = CAFrameRateRange(minimum: 80, maximum: 120, preferred: 120)
        layer.add(slide, forKey: "slide")
        CATransaction.commit()
    }

    // MARK: Pictures

    @objc private func pictureLoaded() {
        for case let cell as MessageCell in list.visibleCells { cell.findPictures() }
    }

    fileprivate func step() {
        let now = Pictures.now
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for case let cell as MessageCell in list.visibleCells { cell.step(now) }
        CATransaction.commit()
    }

    /// The display link would keep the list alive.
    private final class Weak: NSObject {
        weak var list: ChatList?
        init(_ list: ChatList) { self.list = list }
        @MainActor @objc func step() { list?.step() }
    }

    // MARK: Rows

    @objc private func tapped(_ tap: UITapGestureRecognizer) {
        let point = tap.location(in: list)
        if let index = list.indexPathForItem(at: point), let cell = list.cellForItem(at: index) {
            let row = chat.rows[index.item], point = tap.location(in: cell)
            let block = row.blocks.first { $0.frame.insetBy(dx: 0, dy: -4).contains(point) }
            if case .button(let links) = block?.kind { return Previews.shared.ask(links) }
            if let url = block?.url ?? row.link(at: point) {
                if case .image(let file) = block?.kind { return show(ImageViewer(url, file: file)) }
                if block == nil, isImageLink(url: url.absoluteString) { return show(ImageViewer(url)) }
                return UIApplication.shared.open(url)
            }
            if case .signedIn = AccountModel.shared.state, block == nil, let name = row.name(at: point) {
                return chat.draft.mention(name)
            }
        }
        // Closes the keyboard.
        window?.endEditing(true)
        chat.draft.showsEmotes = false
    }

    private func show(_ viewer: ImageViewer) {
        window?.endEditing(true)
        window?.rootViewController?.present(viewer, animated: true)
    }

    func collectionView(
        _ view: UICollectionView, contextMenuConfigurationForItemsAt indexes: [IndexPath], point: CGPoint
    ) -> UIContextMenuConfiguration? {
        guard let index = indexes.first else { return nil }
        let row = chat.rows[index.item].row
        // A held message is not in the chat: it can only be decided about.
        if let hold = row.hold {
            guard case .signedIn = AccountModel.shared.state, hold.status == .pending else { return nil }
            return UIContextMenuConfiguration(actionProvider: { [weak self] _ in UIMenu(children: self?.review(row) ?? []) })
        }
        var actions: [UIAction] = []
        if case .signedIn = AccountModel.shared.state {
            if !row.id.isEmpty, !row.deleted {
                actions.append(UIAction(title: String(localized: "Reply"), image: UIImage(systemName: "arrowshape.turn.up.left")) { [chat] _ in
                    chat.draft.reply(to: row)
                })
            }
            if let name = row.mentionName {
                actions.append(UIAction(title: String(localized: "Mention"), image: UIImage(systemName: "at")) { [chat] _ in
                    chat.draft.mention(name)
                })
            }
        }
        if let reply = row.reply {
            actions.append(UIAction(title: String(localized: "View thread"), image: UIImage(systemName: "bubble.left.and.bubble.right")) { [weak self, chat] _ in
                self?.window?.endEditing(true)
                chat.showThread(reply.thread)
            })
        }
        if !row.text.isEmpty {
            actions.append(UIAction(title: String(localized: "Copy"), image: UIImage(systemName: "doc.on.doc")) { _ in
                UIPasteboard.general.string = row.text
            })
        }
        if case .signedIn = AccountModel.shared.state {
            if !row.text.isEmpty, row.kind != .notice {
                actions.append(UIAction(title: String(localized: "Copy & send"), image: UIImage(systemName: "paperplane")) { [chat] _ in
                    UIPasteboard.general.string = row.text
                    Task {
                        if await chat.draft.send(copy: row.text) { chat.list?.scrollToEnd() }
                    }
                })
            }
            if chat.moderates, let message = ModeratedMessage(row) {
                actions.append(UIAction(title: String(localized: "Moderate"), image: UIImage(systemName: "shield")) { [weak self, chat] _ in
                    self?.window?.endEditing(true)
                    chat.moderated = message
                })
            }
        }
        guard !actions.isEmpty else { return nil }
        return UIContextMenuConfiguration(actionProvider: { _ in UIMenu(children: actions) })
    }

    /// What a moderator can do about a message that AutoMod holds.
    private func review(_ row: Row) -> [UIAction] {
        func action(
            _ title: String.LocalizationValue, _ symbol: String, _ attributes: UIMenuElement.Attributes = [],
            _ moderation: Moderation
        ) -> UIAction {
            UIAction(title: String(localized: title), image: UIImage(systemName: symbol), attributes: attributes) { [weak self, chat] _ in
                Task {
                    do {
                        try await chat.moderate(moderation)
                    } catch {
                        self?.tell(error as? ModerationError ?? .Failed)
                    }
                }
            }
        }
        return [
            action("Allow", "checkmark", .init(), .allow(message: row.id)),
            action("Deny", "xmark", .init(), .deny(message: row.id)),
            action("Ban", "nosign", .destructive, .denyAndBan(message: row.id, login: row.login, userId: row.userId)),
        ]
    }

    private func tell(_ error: ModerationError) {
        let alert = UIAlertController(title: error.explanation, message: nil, preferredStyle: .alert)
        if error == .SignedOut || error == .NotAllowed {
            alert.addAction(UIAlertAction(title: String(localized: "Sign in"), style: .default) { _ in
                SignInModel.shared.start()
            })
        }
        alert.addAction(UIAlertAction(title: String(localized: "OK"), style: .cancel))
        var shown = window?.rootViewController
        while let above = shown?.presentedViewController { shown = above }
        shown?.present(alert, animated: true)
    }

    func collectionView(_ view: UICollectionView, numberOfItemsInSection section: Int) -> Int { chat.rows.count }

    func collectionView(_ view: UICollectionView, cellForItemAt index: IndexPath) -> UICollectionViewCell {
        let cell = view.dequeueReusableCell(withReuseIdentifier: "message", for: index)
        (cell as? MessageCell)?.show(chat.rows[index.item], odd: chat.isOdd(index.item))
        return cell
    }
}

final class MessageCell: UICollectionViewCell {
    private final class TextView: UIView {
        var row: LaidRow?
        override func draw(_ rect: CGRect) { row?.draw() }
    }

    private struct Shown {
        let layer: CALayer
        var url: String
        var effects: UInt32 = 0
        var picture: Picture?
        var frame = -1
    }

    private let text = TextView()
    private let line = UIView()
    private var blocks: [PreviewView] = []
    private var odd = false
    private var shown: [Shown] = []

    override init(frame: CGRect) {
        super.init(frame: frame)
        text.contentMode = .redraw
        text.frame = contentView.bounds
        text.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        contentView.addSubview(text)
        let thin = 1 / traitCollection.displayScale
        line.frame = CGRect(x: 0, y: contentView.bounds.height - thin, width: contentView.bounds.width, height: thin)
        line.autoresizingMask = [.flexibleWidth, .flexibleTopMargin]
        contentView.addSubview(line)
        isAccessibilityElement = true
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (cell: MessageCell, _) in cell.text.setNeedsDisplay() }
    }

    required init?(coder: NSCoder) { nil }

    func setOdd(_ odd: Bool) {
        guard odd != self.odd, let row = text.row, row.preferences.alternates else { return }
        self.odd = odd
        text.backgroundColor = row.preferences.background(of: row.row, odd: odd)
    }

    /// `background` is for a row that is not in the list.
    func show(_ row: LaidRow, odd: Bool, background: UIColor? = nil) {
        text.row = row
        self.odd = odd
        text.backgroundColor = background ?? row.preferences.background(of: row.row, odd: odd)
        line.backgroundColor = row.preferences.color(\.separator)
        line.isHidden = !row.preferences.lines
        while blocks.count > row.blocks.count { blocks.removeLast().removeFromSuperview() }
        for (index, block) in row.blocks.enumerated() {
            if index == blocks.count {
                blocks.append(PreviewView())
                contentView.addSubview(blocks[index])
            }
            blocks[index].show(block, row.preferences)
        }
        for link in row.links { Previews.shared.load(link, maxSize: row.preferences.maxImageSize) }
        text.setNeedsDisplay()
        contentView.alpha = row.row.deleted ? 0.4 : 1
        let event = if case .event(let text, _) = row.row.kind { text } else { "" }
        accessibilityLabel = [event, row.row.name, row.row.text].filter { !$0.isEmpty }.joined(separator: ": ")
        while shown.count > row.pictures.count { shown.removeLast().layer.removeFromSuperlayer() }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for (index, picture) in row.pictures.enumerated() {
            if index == shown.count {
                let layer = CALayer()
                layer.contentsGravity = .resizeAspect
                contentView.layer.addSublayer(layer)
                shown.append(Shown(layer: layer, url: ""))
            }
            shown[index].layer.frame = picture.frame
            if shown[index].url != picture.url || shown[index].effects != picture.effects {
                shown[index].layer.contents = nil
                shown[index].url = picture.url
                shown[index].effects = picture.effects
                shown[index].picture = nil
                shown[index].frame = -1
            }
        }
        findPictures()
        CATransaction.commit()
    }

    /// Shows the pictures that are there by now, and asks for the others.
    func findPictures() {
        for index in shown.indices where shown[index].picture?.isWhole != true {
            let found = Pictures.shared.startOrPicture(shown[index].url, effects: shown[index].effects)
            guard let picture = found, picture !== shown[index].picture else { continue }
            shown[index].picture = picture
            // The same number may be another frame now.
            shown[index].frame = -1
            show(index, frame: picture.frame(at: Pictures.now))
        }
    }

    func step(_ now: CFTimeInterval) {
        for index in shown.indices {
            if let picture = shown[index].picture, picture.isAnimated { show(index, frame: picture.frame(at: now)) }
        }
    }

    private func show(_ index: Int, frame: Int) {
        guard shown[index].frame != frame, let picture = shown[index].picture else { return }
        shown[index].frame = frame
        shown[index].layer.contents = picture.frames[frame]
    }
}

/// Rows of known heights below each other.
private final class Stack: UICollectionViewLayout {
    var heights: () -> [CGFloat] = { [] }
    private var tops: [CGFloat] = [0]

    func top(of item: Int) -> CGFloat { item < tops.count ? tops[item] : 0 }

    override func prepare() {
        tops = [0]
        for height in heights() { tops.append(tops[tops.count - 1] + height) }
    }

    override var collectionViewContentSize: CGSize {
        CGSize(width: collectionView?.bounds.width ?? 0, height: tops[tops.count - 1])
    }

    override func shouldInvalidateLayout(forBoundsChange bounds: CGRect) -> Bool {
        bounds.width != collectionView?.bounds.width
    }

    override func layoutAttributesForItem(at index: IndexPath) -> UICollectionViewLayoutAttributes? {
        guard index.item + 1 < tops.count, let list = collectionView else { return nil }
        let attributes = UICollectionViewLayoutAttributes(forCellWith: index)
        let top = tops[index.item]
        attributes.frame = CGRect(x: 0, y: top, width: list.bounds.width, height: tops[index.item + 1] - top)
        return attributes
    }

    override func layoutAttributesForElements(in rect: CGRect) -> [UICollectionViewLayoutAttributes]? {
        // The first row that reaches into it.
        var low = 0, high = tops.count - 1
        while low < high {
            let middle = (low + high) / 2
            if tops[middle + 1] <= rect.minY { low = middle + 1 } else { high = middle }
        }
        var found: [UICollectionViewLayoutAttributes] = []
        while low + 1 < tops.count, tops[low] < rect.maxY {
            if let row = layoutAttributesForItem(at: IndexPath(item: low, section: 0)) { found.append(row) }
            low += 1
        }
        return found
    }
}
