import SwiftUI

/// The emotes to choose from, in place of the keyboard.
struct EmotePanel: View {
    @ObservedObject var draft: Draft
    /// `nil` until they are read.
    @State private var groups: [EmoteGroup]?
    @State private var search = ""
    @AppStorage("emoteTab") private var tab = 1
    /// Where `keyboardHeight` is kept: 0 until the keyboard was shown.
    static let keyboardHeight = "keyboardHeight"
    @AppStorage(EmotePanel.keyboardHeight) private var keyboard = 0.0
    @ObservedObject private var shownKeyboard = Keyboard.shared
    @Environment(\.bottomRoom) private var below
    @FocusState private var searching: Bool
    @Environment(\.verticalSizeClass) private var room
    @ObservedObject private var preferences = PreferencesModel.shared

    fileprivate static let tabs: [(tab: EmoteTab, name: LocalizedStringResource)] = [
        (.recent, "Recent"), (.channel, "Channel"), (.mine, "My"), (.global, "Global"), (.effects, "Fx"), (.emoji, "Emoji"),
    ]

    /// Those of the tab, or all that are searched for.
    private var shown: [EmoteGroup] {
        let word = search.trimmingCharacters(in: .whitespaces).lowercased()
        guard !word.isEmpty else {
            let tab = Self.tabs[min(max(tab, 0), Self.tabs.count - 1)].tab
            return (groups ?? []).filter { $0.tab == tab }
        }
        // The recent ones are all in another tab too.
        return (groups ?? []).filter { $0.tab != .recent }.compactMap { group in
            let found = group.emotes.filter { $0.search.contains(word) }
            return found.isEmpty ? nil : EmoteGroup(tab: group.tab, title: group.title, emotes: found)
        }
    }

    private var emptyText: LocalizedStringKey {
        if !search.isEmpty { return "Nothing found" }
        let recent = Self.tabs.indices.contains(tab) && Self.tabs[tab].tab == .recent
        return recent ? "Emotes you send here show up in this tab." : "No emotes here"
    }

    /// Whether it takes all the room above the keyboard of its search field. Only
    /// once that is there: before, the panel would get smaller and then grow.
    private var expanded: Bool { draft.searchesEmotes && shownKeyboard.height > 0 }

    /// That of all of the panel to take the place of the keyboard, so that the
    /// message field stays where it is. `nil` to be as high as what is in it.
    private var inPlace: CGFloat? {
        // See `Composer.room`: so much stays free below the panel.
        room != .compact && !expanded && keyboard > 0 ? keyboard - min(below, 10) : nil
    }

    /// Of the emotes, if the panel is as high as what is in it.
    private var height: CGFloat { room == .compact ? 120 : 250 }

    /// Goes to the next tab with 1, or to the one before with -1.
    private func swipe(_ step: Int) {
        // Not while the tabs are hidden.
        guard search.isEmpty, !expanded else { return }
        tab = min(max(tab + step, 0), Self.tabs.count - 1)
    }

    var body: some View {
        let shown = shown
        VStack(spacing: 6) {
            HStack(spacing: 0) {
                TextField("Search emotes", text: $search)
                    .focused($searching)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .submitLabel(.done)
                    .padding(.leading, 12)
                    // The button to clear the search has some room around it already.
                    .padding(.trailing, search.isEmpty ? 12 : 0)
                    .frame(height: 36)
                if !search.isEmpty {
                    Button { search = "" } label: {
                        Image(systemName: "xmark.circle.fill").frame(width: 40, height: 36).contentShape(.rect)
                    }
                    .accessibilityLabel("Clear the search")
                }
            }
            .background(Color(preferences.values.color(\.field)), in: .rect(cornerRadius: 10))
            .padding(.horizontal, 12)
            if search.isEmpty, !expanded {
                TabPicker(tab: $tab)
                    .padding(.horizontal, 12)
            }
            EmoteGrid(groups: shown, preferences: preferences.values, pick: draft.insert, swipe: swipe)
                .overlay {
                    if groups == nil {
                        ProgressView()
                    } else if shown.isEmpty {
                        Text(emptyText).foregroundStyle(Color(preferences.values.color(\.muted)))
                    }
                }
                .frame(height: inPlace == nil && !expanded ? height : nil)
        }
        .frame(height: inPlace)
        .frame(maxHeight: expanded ? .infinity : nil)
        .geometryGroup()
        .task(id: draft.sentCount) { groups = await draft.emotes() }
        .onChange(of: searching) { draft.searchesEmotes = searching }
        .onDisappear { draft.searchesEmotes = false }
    }
}

/// A segmented control with each tab as wide as its name needs, which SwiftUI's
/// picker cannot do: its long names would have less room around them.
private struct TabPicker: UIViewRepresentable {
    @Binding var tab: Int

    func makeUIView(context: Context) -> UISegmentedControl {
        let control = UISegmentedControl()
        control.apportionsSegmentWidthsByContent = true
        control.accessibilityLabel = String(localized: "Emotes")
        for (index, item) in EmotePanel.tabs.enumerated() {
            let name = String(localized: item.name)
            let action: UIAction
            if item.tab == .recent {
                let clock = UIImage(systemName: "clock")
                clock?.accessibilityLabel = name
                action = UIAction(image: clock) { [$tab] _ in $tab.wrappedValue = index }
            } else {
                action = UIAction(title: name) { [$tab] _ in $tab.wrappedValue = index }
            }
            control.insertSegment(action: action, at: index, animated: false)
        }
        return control
    }

    func updateUIView(_ control: UISegmentedControl, context: Context) {
        control.selectedSegmentIndex = min(max(tab, 0), EmotePanel.tabs.count - 1)
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: UISegmentedControl, context: Context) -> CGSize? {
        let own = uiView.intrinsicContentSize
        return CGSize(width: proposal.width ?? own.width, height: own.height)
    }
}

/// There may be thousands, so only those in view exist.
private struct EmoteGrid: UIViewRepresentable {
    let groups: [EmoteGroup]
    let preferences: Preferences
    let pick: (PanelEmote) -> Void
    let swipe: (Int) -> Void

    func makeUIView(context: Context) -> EmoteGridView { EmoteGridView() }

    func updateUIView(_ grid: EmoteGridView, context: Context) {
        grid.pick = pick
        grid.swipe = swipe
        grid.show(groups, titles: preferences.color(\.muted))
    }
}

private final class EmoteGridView: UIView, UICollectionViewDataSource, UICollectionViewDelegateFlowLayout {
    var pick: (PanelEmote) -> Void = { _ in }
    var swipe: (Int) -> Void = { _ in }
    private var groups: [EmoteGroup] = []
    private var titles = UIColor.secondaryLabel
    private let layout = UICollectionViewFlowLayout()
    private let list: UICollectionView
    private var link: CADisplayLink?
    /// Where the list was at the last step, and when.
    private var last: (y: CGFloat, at: CFTimeInterval) = (0, 0)
    /// Whether emotes go by too fast to load all of them.
    private var flies = false
    /// In how many of the next steps to tell what is in view: it changes a bit later.
    private var settling = 0

    init() {
        layout.minimumInteritemSpacing = 0
        layout.minimumLineSpacing = 0
        layout.sectionInset = UIEdgeInsets(top: 0, left: 8, bottom: 4, right: 8)
        list = UICollectionView(frame: .zero, collectionViewLayout: layout)
        super.init(frame: .zero)
        list.backgroundColor = .clear
        list.dataSource = self
        list.delegate = self
        list.register(EmoteCell.self, forCellWithReuseIdentifier: "emote")
        list.register(
            UICollectionViewListCell.self, forSupplementaryViewOfKind: UICollectionView.elementKindSectionHeader,
            withReuseIdentifier: "title")
        addSubview(list)
        for direction in [UISwipeGestureRecognizer.Direction.left, .right] {
            let recognizer = UISwipeGestureRecognizer(target: self, action: #selector(swiped))
            recognizer.direction = direction
            list.addGestureRecognizer(recognizer)
        }
        NotificationCenter.default.addObserver(self, selector: #selector(pictureLoaded), name: Pictures.loaded, object: nil)
    }

    required init?(coder: NSCoder) { nil }

    func show(_ groups: [EmoteGroup], titles: UIColor) {
        self.titles = titles
        guard groups != self.groups else { return }
        self.groups = groups
        list.reloadData()
        list.contentOffset = .zero
        settling = 3
        loadStills()
    }

    private func loadStills() {
        guard window != nil else { return }
        Stills.shared.load(groups.flatMap { $0.emotes.compactMap(\.image) }) { [weak self] in self?.pictureLoaded() }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard list.frame != bounds else { return }
        list.frame = bounds
        let width = bounds.width - layout.sectionInset.left - layout.sectionInset.right
        guard width > 44 else { return }
        layout.itemSize = CGSize(width: (width / (width / 46).rounded(.down)).rounded(.down), height: 44)
    }

    // The link keeps its target, so it only exists while this is shown.
    override func didMoveToWindow() {
        super.didMoveToWindow()
        link?.invalidate()
        link = nil
        guard window != nil else {
            Pictures.shared.panelShows([])
            return Stills.shared.stop()
        }
        settling = 3
        loadStills()
        let link = CADisplayLink(target: self, selector: #selector(step))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 15, maximum: 30, preferred: 30)
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    @objc private func step() {
        let now = Pictures.now
        let time = CACurrentMediaTime(), y = list.contentOffset.y
        // Points per second: more than three times the height of the panel.
        let flew = flies
        flies = abs(y - last.y) / max(time - last.at, 0.001) > 800
        if y != last.y { settling = 3 }
        last = (y, time)
        let cells = list.visibleCells.compactMap { $0 as? EmoteCell }
        if settling > 0 {
            settling -= 1
            Pictures.shared.panelShows(cells.compactMap(\.url))
        }
        for cell in cells {
            if flew, !flies { cell.find() }
            cell.step(now)
        }
    }

    @objc private func swiped(_ recognizer: UISwipeGestureRecognizer) {
        swipe(recognizer.direction == .left ? 1 : -1)
    }

    @objc private func pictureLoaded() {
        for case let cell as EmoteCell in list.visibleCells { cell.find(loads: !flies) }
    }

    func numberOfSections(in view: UICollectionView) -> Int { groups.count }

    func collectionView(_ view: UICollectionView, numberOfItemsInSection section: Int) -> Int {
        groups[section].emotes.count
    }

    func collectionView(_ view: UICollectionView, cellForItemAt index: IndexPath) -> UICollectionViewCell {
        let cell = view.dequeueReusableCell(withReuseIdentifier: "emote", for: index)
        (cell as? EmoteCell)?.show(groups[index.section].emotes[index.item], loads: !flies)
        return cell
    }

    /// Cells are made ahead, and miss what arrives before they are in view.
    func collectionView(_ view: UICollectionView, willDisplay cell: UICollectionViewCell, forItemAt index: IndexPath) {
        (cell as? EmoteCell)?.find(loads: !flies)
    }

    func collectionView(
        _ view: UICollectionView, layout: UICollectionViewLayout, referenceSizeForHeaderInSection section: Int
    ) -> CGSize {
        groups[section].title.isEmpty ? .zero : CGSize(width: view.bounds.width, height: 28)
    }

    func collectionView(
        _ view: UICollectionView, viewForSupplementaryElementOfKind kind: String, at index: IndexPath
    ) -> UICollectionReusableView {
        let title = view.dequeueReusableSupplementaryView(ofKind: kind, withReuseIdentifier: "title", for: index)
        if let title = title as? UICollectionViewListCell {
            var content = UIListContentConfiguration.plainHeader()
            content.text = groups[index.section].title
            content.textProperties.font = .preferredFont(forTextStyle: .caption1)
            content.textProperties.color = titles
            content.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 4, leading: 12, bottom: 4, trailing: 12)
            title.contentConfiguration = content
            title.backgroundConfiguration = .clear()
        }
        return title
    }

    func collectionView(_ view: UICollectionView, didSelectItemAt index: IndexPath) {
        view.deselectItem(at: index, animated: false)
        pick(groups[index.section].emotes[index.item])
    }

    /// Tells the name.
    func collectionView(
        _ view: UICollectionView, contextMenuConfigurationForItemsAt indexes: [IndexPath], point: CGPoint
    ) -> UIContextMenuConfiguration? {
        guard let index = indexes.first else { return nil }
        let text = groups[index.section].emotes[index.item].text
        return UIContextMenuConfiguration(actionProvider: { _ in
            UIMenu(title: text, children: [
                UIAction(title: String(localized: "Copy"), image: UIImage(systemName: "doc.on.doc")) { _ in
                    UIPasteboard.general.string = text
                },
            ])
        })
    }
}

private final class EmoteCell: UICollectionViewCell {
    private let picture = UIView()
    private let label = UILabel()
    private var emote: PanelEmote?
    var url: String? { emote?.image }
    private var shown: Picture?
    private var frameShown = 0
    /// What is taken from the time, so that a start of an animation is played
    /// from its beginning, and all of it goes on from there.
    private var since: CFTimeInterval = 0

    override init(frame: CGRect) {
        super.init(frame: frame)
        picture.layer.contentsGravity = .resizeAspect
        picture.frame = contentView.bounds.insetBy(dx: 3, dy: 6)
        picture.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        label.textAlignment = .center
        label.adjustsFontSizeToFitWidth = true
        label.minimumScaleFactor = 0.3
        label.frame = contentView.bounds.insetBy(dx: 2, dy: 2)
        label.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        contentView.addSubview(picture)
        contentView.addSubview(label)
        isAccessibilityElement = true
        accessibilityTraits = .button
    }

    required init?(coder: NSCoder) { nil }

    func show(_ emote: PanelEmote, loads: Bool) {
        self.emote = emote
        accessibilityLabel = emote.text
        shown = nil
        picture.layer.contents = nil
        label.text = emote.image == nil ? emote.text : nil
        label.font = .systemFont(ofSize: 28)
        find(loads: loads)
    }

    /// Shows the first frame, then the start of the animation, until all is there,
    /// which is loaded if `loads`.
    func find(loads: Bool = true) {
        guard shown?.isWhole != true, let emote, let url = emote.image else { return }
        let found = Pictures.shared.startOrPicture(url, loads: loads, inPanel: true)
        // A start that is gone from its cache again stays on the screen.
        if shown != nil, found == nil || found === shown { return }
        let now = Pictures.now
        // Where the start is, or the beginning. What was never cut short is in
        // step with its copies.
        since = if shown != nil { now - position(now) } else if found?.isWhole == false { now } else { 0 }
        shown = found
        if let shown {
            label.text = nil
            frameShown = shown.frame(at: position(now))
            setFrame(shown.frames[frameShown])
        } else if let still = Stills.shared.still(url) {
            setFrame(still)
        } else if Pictures.shared.isMissing(url) {
            label.font = .preferredFont(forTextStyle: .caption2)
            label.text = emote.text
        }
    }

    func step(_ now: CFTimeInterval) {
        guard let shown, shown.isAnimated else { return }
        let frame = shown.frame(at: position(now))
        guard frame != frameShown else { return }
        frameShown = frame
        setFrame(shown.frames[frame])
    }

    /// How far into the animation to be. A start waits at its end for the rest.
    private func position(_ now: CFTimeInterval) -> CFTimeInterval {
        // The time stands still when nothing should move.
        guard now > 0, let shown else { return 0 }
        let time = max(now - since, 0)
        return shown.isWhole ? time : min(time, shown.length - 0.001)
    }

    private func setFrame(_ image: CGImage) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        picture.layer.contents = image
        CATransaction.commit()
    }
}
