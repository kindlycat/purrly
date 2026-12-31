import SwiftUI
import UniformTypeIdentifiers

/// The open channels, remembered for the next start.
@MainActor
final class Tabs: ObservableObject {
    @Published private(set) var chats: [Chat] = []
    /// The names of those that are live, which is only known to an account.
    @Published private(set) var live: Set<String> = []
    @Published var selected: String? {
        didSet {
            UserDefaults.standard.set(selected, forKey: "selected")
            if oldValue != selected { chats.first { $0.id == oldValue }?.draft.closeEmotes() }
            // What came in the one that was left has been seen too.
            for chat in chats where chat.mentioned && [oldValue, selected].contains(chat.id) { chat.mentioned = false }
        }
    }
    /// The tab that slides into view after a swipe, until it is selected.
    @Published var coming: String?
    /// The one to mark in the bar.
    var marked: String? { coming ?? selected }

    init() {
        // Not with `open`, which selects each of them and saves that.
        let names = UserDefaults.standard.stringArray(forKey: "channels") ?? []
        chats = names.compactMap { try? Chat(name: $0) }
        let last = UserDefaults.standard.string(forKey: "selected")
        selected = chats.contains { $0.id == last } ? last : chats.first?.id
    }

    var current: Chat? { chats.first { $0.id == selected } }

    /// Opens a channel by its name or a link to it, or shows it if it is open.
    func open(_ name: String) throws {
        // A second chat would connect only to be closed at once.
        if let login = channelLogin(name: name), chats.contains(where: { $0.id == login }) {
            selected = login
            return
        }
        let chat = try Chat(name: name)
        chats.append(chat)
        save()
        selected = chat.id
    }

    func close(_ chat: Chat) {
        guard let index = chats.firstIndex(where: { $0 === chat }) else { return }
        chat.close()
        chats.remove(at: index)
        if selected == chat.id {
            selected = chats.isEmpty ? nil : chats[min(index, chats.count - 1)].id
        }
        save()
    }

    /// The one that is `step` places to the right of `chat`.
    func neighbor(of chat: Chat, by step: Int) -> Chat? {
        guard let index = chats.firstIndex(where: { $0 === chat }), chats.indices.contains(index + step) else { return nil }
        return chats[index + step]
    }

    /// Moves the tab `id` to the place of `other`. While live channels are kept
    /// first, only among those that are live, or among the others.
    func move(_ id: String, to other: String) {
        guard id != other, let from = chats.firstIndex(where: { $0.id == id }),
              let to = chats.firstIndex(where: { $0.id == other }) else { return }
        if PreferencesModel.shared.values.liveFirst, live.contains(id) != live.contains(other) { return }
        chats.insert(chats.remove(at: from), at: to)
        save()
    }

    /// Keeps track of who is live until it is cancelled. If `sorts`, live channels
    /// come first: the others keep their order, and one that changes moves to the
    /// end of the live ones.
    func followLive(sorts: Bool) async {
        while !Task.isCancelled {
            let names = chats.map(\.id)
            // What is known stays when it cannot be loaded.
            if !names.isEmpty, let found = try? await client.liveAmong(logins: names), !Task.isCancelled {
                let now = Set(found), before = live
                if live != now { live = now }
                for chat in chats where names.contains(chat.id) { chat.setLive(now.contains(chat.id)) }
                Watching.shared.checked(
                    live: now, new: chats.map(\.id).filter { now.contains($0) && !before.contains($0) },
                    selected: selected)
                if sorts {
                    let order = liveOrder(names: chats.map(\.id), before: Array(before), now: found)
                    if order != chats.map(\.id) {
                        chats = order.compactMap { name in chats.first { $0.id == name } }
                        save()
                    }
                }
            }
            try? await Task.sleep(for: .seconds(15))
        }
    }

    func forgetLive() { if !live.isEmpty { live = [] } }

    private func save() {
        UserDefaults.standard.set(chats.map(\.id), forKey: "channels")
    }
}

struct TabsView: View {
    /// Leaves 3 points above and below the tabs.
    static let barHeight: CGFloat = 38

    @ObservedObject var tabs: Tabs
    @State private var adding = false
    @State private var showsMentions = false
    /// The mention to reply to once their sheet has closed.
    @State private var answered: Mention?
    /// The tab that is dragged to another place, or was the last one.
    @State private var dragged: String?
    /// The user wants to sign in once the sheet has closed.
    @State private var signsIn = false
    @ObservedObject private var watching = Watching.shared
    @AppStorage(Watching.showKey) private var showsPlayer = true
    @AppStorage(Watching.autoKey) private var opensStreams = true
    /// Whether the chat is shown without the tabs above it.
    @AppStorage("hidesTabs") private var hidesTabs = false
    /// Whether only the stream is shown.
    @State private var fullScreen = false
    /// Whether the screen was turned for that, not the phone.
    @State private var turned = false
    /// The side without the camera of a phone held sideways.
    @State private var freeSide: Edge.Set = []
    /// The room that the system keeps free at the bottom.
    @State private var bottomRoom: CGFloat = 0
    /// The room for the stream and the chat together.
    @State private var room = CGSize.zero
    /// How high the stream is with the chat below it, as a share of what its
    /// width needs.
    @AppStorage("streamShare") private var streamShare = 1.0
    /// How wide the chat is with the stream to the left of it.
    @AppStorage("chatWidth") private var chatWidth = 300.0
    @Environment(\.verticalSizeClass) private var height
    @Environment(\.scenePhase) private var phase
    @ObservedObject private var model = PreferencesModel.shared
    @ObservedObject private var account = AccountModel.shared

    /// When any of it changes, it is asked anew who is live.
    private struct LiveCheck: Equatable {
        let signedIn: Bool, sorts: Bool, active: Bool, names: Set<String>
    }

    private var liveCheck: LiveCheck {
        var signedIn: Bool { if case .signedIn = account.state { true } else { false } }
        return LiveCheck(
            signedIn: signedIn, sorts: model.values.liveFirst, active: phase == .active,
            names: Set(tabs.chats.map(\.id)))
    }

    /// The chat is read without touching it. A stream that plays keeps the screen
    /// on in any case.
    private var keepsAwake: Bool { model.values.keepsScreenOn && tabs.current != nil }

    /// The channel to play, if it is still open.
    private var stream: String? { tabs.chats.contains { $0.id == watching.channel } ? watching.channel : nil }

    /// The phone is held sideways.
    private var sideways: Bool { height == .compact }

    /// The side of the screen that the chat reaches to, beyond where the system
    /// keeps room for the camera on both.
    private var wideSide: Edge.Set {
        guard sideways, !fullScreen else { return [] }
        // The chat is to the right of the stream.
        return stream == nil ? freeSide : freeSide.intersection(.trailing)
    }

    /// The height of the stream that needs all of the width.
    private var wholeHeight: CGFloat { (room.width * 9 / 16).rounded() }

    /// The height of the stream above the chat, if the user made it smaller.
    private var smallHeight: CGFloat? {
        guard !sideways, !fullScreen, streamShare < 1, room.width > 0 else { return nil }
        // The buttons over it need some.
        let height = max(160, (wholeHeight * streamShare).rounded())
        return height < wholeHeight ? height : nil
    }

    /// The width of the chat next to the stream, whose buttons need some too.
    private var sideWidth: CGFloat {
        guard room.width > 0 else { return chatWidth }
        return min(max(220, chatWidth), max(300, room.width - 320))
    }

    /// Between the stream and the chat, to give one of them more room.
    private var divider: some View {
        ResizeHandle(
            sideways: sideways,
            // The tabs are below the line.
            onlyAbove: !sideways && (!hidesTabs || tabs.current == nil),
            // Of the stream above, or of the chat to the right.
            size: sideways ? sideWidth : smallHeight ?? wholeHeight,
            resize: { size in
                if sideways {
                    chatWidth = min(max(220, size), max(300, room.width - 320))
                } else if wholeHeight > 0 {
                    streamShare = min(max(160, size) / wholeHeight, 1)
                }
            },
            reset: { if sideways { chatWidth = 300 } else { streamShare = 1 } })
    }

    /// Not to be called in `body`: the window would lay out its views while they
    /// are updated, after which SwiftUI no longer notices changes of the chat.
    private func findInsets() {
        let scene = UIApplication.shared.connectedScenes.first as? UIWindowScene
        // Without a camera in the screen, no room is kept.
        let insets = scene?.windows.first?.safeAreaInsets ?? .zero
        // They are named after the side that is opposite to the camera.
        let side: Edge.Set = switch scene?.effectiveGeometry.interfaceOrientation {
        case .landscapeRight where insets.right > 0: .trailing
        case .landscapeLeft where insets.left > 0: .leading
        default: []
        }
        if side != freeSide { freeSide = side }
        if insets.bottom != bottomRoom { bottomRoom = insets.bottom }
    }

    var body: some View {
        // The same views in both, so that the stream goes on when the phone is
        // turned.
        let layout = sideways ? AnyLayout(HStackLayout(spacing: 0)) : AnyLayout(VStackLayout(spacing: 0))
        layout {
            if let stream {
                PlayerView(channel: stream, fills: sideways || fullScreen || smallHeight != nil, fullScreen: $fullScreen)
                    .frame(height: smallHeight)
                    // Also behind the clock.
                    .background { Color.black.ignoresSafeArea() }
            }
            if !fullScreen {
                VStack(spacing: 0) {
                    if !hidesTabs || tabs.current == nil {
                        bar
                        Divider()
                    }
                    if let chat = tabs.current {
                        ChatView(chat: chat, tabs: tabs, openChannel: { adding = true }, showMentions: { showsMentions = true })
                            .id(chat.id)
                    } else {
                        ContentUnavailableView {
                            Label("No channels", systemImage: "bubble.left.and.bubble.right")
                        } actions: {
                            Button("Open a channel") { adding = true }
                                .buttonStyle(.borderedProminent)
                                // Not in the color of the texts around it.
                                .foregroundStyle(Color(model.values.color(\.background)))
                        }
                        // Where it is with a channel.
                        .safeAreaInset(edge: .bottom, alignment: .leading, spacing: 0) {
                            MainMenu(channel: nil, openChannel: { adding = true }, showMentions: { showsMentions = true })
                                .padding(.vertical, 6)
                                .padding(.horizontal, sideways ? 12 : 24)
                                .padding(wideSide, 12)
                        }
                    }
                }
                .frame(width: sideways && stream != nil ? sideWidth : nil)
                // Not on the chat, which is replaced after a swipe.
                .overlay(alignment: .top) { if hidesTabs, tabs.current != nil { SwipedName(tabs: tabs) } }
                .overlay(alignment: sideways ? .leading : .top) { if stream != nil { divider } }
                // Without a second color, which symbols and steppers would be filled with.
                .foregroundStyle(Color(model.values.color(\.text)))
            }
        }
        .onGeometryChange(for: CGSize.self) { $0.size } action: { size in
            room = size
            findInsets()
        }
        .ignoresSafeArea(.container, edges: wideSide)
        .environment(\.wideSide, wideSide)
        .environment(\.bottomRoom, bottomRoom)
        .background {
            Color(model.values.color(\.background)).ignoresSafeArea()
                .onGeometryChange(for: CGSize.self) { $0.size } action: { _ in findInsets() }
        }
        // Turned from one side to the other, the size stays the same.
        .background { TurnObserver(turned: findInsets) }
        .tint(Color(model.values.color(\.link)))
        .onAppear { model.applyScheme() }
        .task(id: liveCheck) {
            if !liveCheck.signedIn { tabs.forgetLive() }
            if liveCheck.signedIn, liveCheck.active { await tabs.followLive(sorts: liveCheck.sorts) }
        }
        .onChange(of: stream != nil, initial: true) { StatusBar.setWhite(stream != nil) }
        .onChange(of: keepsAwake, initial: true) { UIApplication.shared.isIdleTimerDisabled = keepsAwake }
        .statusBarHidden(fullScreen)
        .persistentSystemOverlays(fullScreen ? .hidden : .automatic)
        // Closed: it is not to start when the channel is opened again.
        .onChange(of: tabs.chats.map(\.id)) {
            if stream == nil { watching.close() }
        }
        .onChange(of: stream == nil) { if stream == nil { fullScreen = false } }
        .onChange(of: showsPlayer) { if showsPlayer { openLive() } else { watching.close() } }
        .onChange(of: opensStreams) { if opensStreams { openLive() } }
        .onChange(of: fullScreen) { turnScreen() }
        .onChange(of: sideways) { if !sideways { fullScreen = false } }
        .sheet(isPresented: $adding) {
            if signsIn { SignInModel.shared.start() }
            signsIn = false
        } content: {
            OpenChannelView(tabs: tabs) { signsIn = true }
        }
        .sheet(isPresented: $showsMentions) {
            // Not before: the message field would not get the keyboard.
            if let answered, !answered.row.id.isEmpty, !answered.row.deleted { answered.chat.draft.reply(to: answered.row) }
            answered = nil
        } content: {
            MentionsView(tabs: tabs) { mention in
                answered = mention
                tabs.selected = mention.chat.id
                showsMentions = false
            }
        }
    }

    /// Opens the player for what is live, after a setting of it was turned on.
    private func openLive() {
        watching.turnedOn(live: tabs.chats.map(\.id).filter(tabs.live.contains), selected: tabs.selected)
    }

    /// Turns the screen sideways for the full screen, and back after it unless the
    /// phone is held that way by now.
    private func turnScreen() {
        let device = UIDevice.current
        if fullScreen {
            device.beginGeneratingDeviceOrientationNotifications()
            turned = !sideways
            if turned { turn(.landscapeRight) }
        } else {
            if turned, !device.orientation.isLandscape { turn(.portrait) }
            turned = false
            device.endGeneratingDeviceOrientationNotifications()
        }
    }

    private func turn(_ orientation: UIInterfaceOrientationMask) {
        let scene = UIApplication.shared.connectedScenes.first as? UIWindowScene
        scene?.requestGeometryUpdate(.iOS(interfaceOrientations: orientation))
    }

    private var bar: some View {
        HStack(spacing: 0) {
            if showsPlayer, let chat = tabs.current {
                // While another channel plays, this changes to the one shown.
                let shown = stream == chat.id
                Button { if shown { watching.hide() } else { watching.show(chat.id) } } label: {
                    Image(systemName: shown ? "play.rectangle.fill" : "play.rectangle")
                        .padding(.leading, 10).padding(.trailing, 6).frame(height: TabsView.barHeight)
                        .contentShape(.rect)
                }
                .accessibilityLabel(shown ? "Show only the chat" : "Watch the stream")
            }
            ScrollViewReader { scroller in
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 4) {
                        ForEach(tabs.chats) { chat in
                            TabButton(chat: chat, tabs: tabs)
                                .id(chat.id)
                                // Also when it is new, or gets wider.
                                .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { _ in
                                    if chat.id == tabs.selected { scroller.scrollTo(chat.id) }
                                }
                                .onDrag {
                                    dragged = chat.id
                                    // Not as text, which the message field would take.
                                    let item = NSItemProvider()
                                    item.registerDataRepresentation(for: .data, visibility: .ownProcess) { done in
                                        done(Data(chat.id.utf8), nil)
                                        return nil
                                    }
                                    return item
                                }
                                .onDrop(of: [.data], delegate: TabDrop(
                                    tab: chat.id, tabs: tabs, dragged: $dragged, show: { scroller.scrollTo($0) }))
                        }
                    }
                    .padding(.horizontal, 4)
                }
                .onChange(of: tabs.marked, initial: true) {
                    scroller.scrollTo(tabs.marked)
                }
                // The button to watch takes room once there is a channel.
                .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { _ in
                    scroller.scrollTo(tabs.selected)
                }
            }
        }
        // Out of the round corner.
        .padding(wideSide, 16)
        .frame(height: Self.barHeight)
    }
}

extension EnvironmentValues {
    /// The side at which the chat reaches into the round corners of the screen.
    @Entry var wideSide: Edge.Set = []
    /// The room that the system keeps free at the bottom of the screen, without
    /// the keyboard.
    @Entry var bottomRoom: CGFloat = 0
}

/// The channel that a swipe led to, over the top of the chat for a moment.
private struct SwipedName: View {
    @ObservedObject var tabs: Tabs
    @ObservedObject private var model = PreferencesModel.shared
    /// Each swipe is counted, to start the time anew.
    @State private var swiped: (name: String?, count: Int) = (nil, 0)

    var body: some View {
        let colors = model.values
        ZStack {
            // Not once another one was chosen some other way.
            if let name = swiped.name, name == tabs.marked {
                Text(name)
                    .font(.subheadline.weight(.semibold))
                    .padding(.horizontal, 16)
                    .frame(height: 32)
                    .background(Color(colors.color(\.field)), in: .capsule)
                    .overlay { Capsule().strokeBorder(Color(colors.color(\.border))) }
                    .shadow(color: .black.opacity(0.2), radius: 6, y: 2)
                    .transition(.opacity)
            }
        }
        // Below the handle to resize the stream.
        .padding(.top, 14)
        .allowsHitTesting(false)
        .animation(.easeInOut(duration: 0.2), value: swiped.name)
        .onChange(of: tabs.coming) {
            if let name = tabs.coming { swiped = (name, swiped.count + 1) }
        }
        .task(id: swiped.count) {
            try? await Task.sleep(for: .seconds(3))
            if !Task.isCancelled { swiped.name = nil }
        }
    }
}

/// Lies on the line between the stream and the chat, to be dragged.
private struct ResizeHandle: View {
    /// Whether the chat is to the right of the stream, and not below it.
    let sideways: Bool
    /// Whether it cannot be touched below the line, to leave that to the tabs.
    let onlyAbove: Bool
    /// What is changed by it.
    let size: CGFloat
    let resize: (CGFloat) -> Void
    let reset: () -> Void
    /// Where the current drag began, and the size at that time.
    @State private var start: (place: CGPoint, size: CGFloat)?

    /// How far it can be touched on both sides of the line. Not more, as there
    /// are buttons on both.
    private static let reach: CGFloat = 11
    /// The same above the line alone, which needs more to be hit.
    private static let reachAbove: CGFloat = 16

    var body: some View {
        Capsule()
            .fill(.gray)
            .frame(width: sideways ? 4 : 36, height: sideways ? 36 : 4)
            // Stays on the line, which is then the lower edge.
            .offset(y: onlyAbove ? 2 : 0)
            .frame(
                width: sideways ? Self.reach * 2 : 64,
                height: sideways ? 100 : onlyAbove ? Self.reachAbove : Self.reach * 2,
                alignment: onlyAbove ? .bottom : .center)
            .contentShape(.rect)
            .onTapGesture(count: 2, perform: reset)
            // Not in its own space, which moves along.
            .gesture(DragGesture(minimumDistance: 2, coordinateSpace: .global).onChanged { drag in
                // Of an earlier drag, if the system cancelled that.
                if start?.place != drag.startLocation { start = (drag.startLocation, size) }
                guard let start else { return }
                resize(start.size + (sideways ? -drag.translation.width : drag.translation.height))
            })
            .offset(x: sideways ? -Self.reach : 0, y: sideways ? 0 : onlyAbove ? -Self.reachAbove : -Self.reach)
            .accessibilityElement()
            .accessibilityLabel(sideways ? "Width of the chat" : "Height of the stream")
            .accessibilityValue(Text(verbatim: "\(Int(size))"))
            .accessibilityAdjustableAction { direction in
                switch direction {
                case .increment: resize(size + 20)
                case .decrement: resize(size - 20)
                @unknown default: break
                }
            }
    }
}

/// Tells when the screen was turned.
private struct TurnObserver: UIViewControllerRepresentable {
    let turned: () -> Void

    func makeUIViewController(context: Context) -> Controller { Controller() }
    func updateUIViewController(_ controller: Controller, context: Context) { controller.turned = turned }

    final class Controller: UIViewController {
        var turned: () -> Void = {}

        override func loadView() {
            view = UIView()
            view.isUserInteractionEnabled = false
            view.backgroundColor = .clear
        }

        override func viewWillTransition(to size: CGSize, with coordinator: any UIViewControllerTransitionCoordinator) {
            super.viewWillTransition(to: size, with: coordinator)
            coordinator.animate(alongsideTransition: nil) { [weak self] _ in self?.turned() }
        }
    }
}

/// The clock and the battery at the top.
@MainActor
private enum StatusBar {
    private static var white = false
    private static var changed: AnyClass?

    /// Makes them white in light themes too. SwiftUI only offers that together with
    /// its navigation bar, so its view controller is made to answer differently.
    static func setWhite(_ white: Bool) {
        self.white = white
        for case let scene as UIWindowScene in UIApplication.shared.connectedScenes {
            guard let controller = scene.windows.first?.rootViewController, let type = object_getClass(controller) else {
                continue
            }
            let selector = #selector(getter: UIViewController.preferredStatusBarStyle)
            if changed != type, let method = class_getInstanceMethod(type, selector) {
                let style: @convention(block) (UIViewController) -> Int = { _ in
                    let style = MainActor.assumeIsolated { Self.white ? UIStatusBarStyle.lightContent : .default }
                    return style.rawValue
                }
                class_replaceMethod(type, selector, imp_implementationWithBlock(style), method_getTypeEncoding(method))
                changed = type
            }
            controller.setNeedsStatusBarAppearanceUpdate()
        }
    }
}

/// Moves the dragged tab to the place of the one that it is over.
private struct TabDrop: DropDelegate {
    let tab: String
    let tabs: Tabs
    @Binding var dragged: String?
    let show: (String) -> Void

    func validateDrop(info: DropInfo) -> Bool { dragged != nil }

    func dropEntered(info: DropInfo) {
        guard let dragged, dragged != tab, let before = tabs.chats.firstIndex(where: { $0.id == dragged }) else { return }
        withAnimation(.snappy) {
            tabs.move(dragged, to: tab)
            // Brings the next one into view, to be able to drag further.
            guard let now = tabs.chats.firstIndex(where: { $0.id == dragged }), now != before else { return }
            let next = now > before ? now + 1 : now - 1
            show(tabs.chats.indices.contains(next) ? tabs.chats[next].id : dragged)
        }
    }

    func dropUpdated(info: DropInfo) -> DropProposal? { DropProposal(operation: .move) }

    func performDrop(info: DropInfo) -> Bool {
        dragged = nil
        return true
    }
}

private struct TabButton: View {
    @ObservedObject var chat: Chat
    @ObservedObject var tabs: Tabs
    @ObservedObject private var model = PreferencesModel.shared

    var body: some View {
        let selected = chat.id == tabs.marked, mentioned = chat.mentioned && !selected
        Button { tabs.selected = chat.id } label: {
            HStack(spacing: 5) {
                name(selected: selected, mentioned: mentioned)
                    .font(.subheadline.weight(selected ? .semibold : .regular))
                if tabs.live.contains(chat.id) {
                    Circle().fill(Color(model.values.color(\.red))).frame(width: 6, height: 6).accessibilityLabel("Live")
                }
            }
            .padding(.horizontal, 12)
            .frame(height: 32)
            .background(selected ? Color(model.values.color(\.border)) : .clear, in: .capsule)
            .contentShape([.dragPreview, .contextMenuPreview], .capsule)
            .frame(height: TabsView.barHeight)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityHint(mentioned ? Text("You were mentioned") : Text(verbatim: ""))
        .contextMenu {
            Button("Close", systemImage: "xmark", role: .destructive) { tabs.close(chat) }
        }
    }

    @ViewBuilder private func name(selected: Bool, mentioned: Bool) -> some View {
        if mentioned {
            Text(chat.id).foregroundStyle(Color(model.values.color(\.red)))
        } else {
            Text(chat.id).foregroundStyle(Color(model.values.color(selected ? \.text : \.muted)))
        }
    }
}
