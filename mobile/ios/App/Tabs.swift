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
        let chat = try Chat(name: name)
        if chats.contains(where: { $0.id == chat.id }) {
            chat.close()
        } else {
            chats.append(chat)
            save()
        }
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
                let now = Set(found), changed = now.symmetricDifference(live)
                if live != now { live = now }
                let place = { (chat: Chat) in
                    switch (now.contains(chat.id), changed.contains(chat.id)) {
                    case (true, false): 0
                    case (true, true): 1
                    case (false, true): 2
                    case (false, false): 3
                    }
                }
                let sorted = (0...3).flatMap { group in chats.filter { place($0) == group } }
                if sorts, sorted.map(\.id) != chats.map(\.id) {
                    chats = sorted
                    save()
                }
            }
            try? await Task.sleep(for: .seconds(30))
        }
    }

    func forgetLive() { if !live.isEmpty { live = [] } }

    private func save() {
        UserDefaults.standard.set(chats.map(\.id), forKey: "channels")
    }
}

struct TabsView: View {
    @ObservedObject var tabs: Tabs
    @State private var adding = false
    /// The tab that is dragged to another place, or was the last one.
    @State private var dragged: String?
    /// The user wants to sign in once the sheet has closed.
    @State private var signsIn = false
    /// The channel whose stream is shown. It stays when another tab is selected.
    @AppStorage("watched") private var watched: String?
    /// Whether only the stream is shown.
    @State private var fullScreen = false
    /// Whether the screen was turned for that, not the phone.
    @State private var turned = false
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

    /// The channel to play, if it is still open.
    private var stream: String? { tabs.chats.contains { $0.id == watched } ? watched : nil }

    /// The phone is held sideways.
    private var sideways: Bool { height == .compact }

    var body: some View {
        // The same views in both, so that the stream goes on when the phone is
        // turned.
        let layout = sideways ? AnyLayout(HStackLayout(spacing: 0)) : AnyLayout(VStackLayout(spacing: 0))
        layout {
            if let stream {
                PlayerView(channel: stream, fills: sideways || fullScreen, fullScreen: $fullScreen)
                    .ignoresSafeArea(.keyboard)
                    // Also behind the clock.
                    .background { Color.black.ignoresSafeArea() }
            }
            if !fullScreen {
                VStack(spacing: 0) {
                    bar
                    Divider()
                    if let chat = tabs.current {
                        ChatView(chat: chat, tabs: tabs).id(chat.id)
                    } else {
                        ContentUnavailableView {
                            Label("No channels", systemImage: "bubble.left.and.bubble.right")
                        } actions: {
                            Button("Open a channel") { adding = true }
                                .buttonStyle(.borderedProminent)
                                // Not in the color of the texts around it.
                                .foregroundStyle(Color(model.values.color(\.background)))
                        }
                    }
                }
                .frame(width: sideways && stream != nil ? 300 : nil)
                // Without a second color, which symbols and steppers would be filled with.
                .foregroundStyle(Color(model.values.color(\.text)))
            }
        }
        .background(Color(model.values.color(\.bar)).ignoresSafeArea())
        .tint(Color(model.values.color(\.link)))
        .onAppear { model.applyScheme() }
        .task(id: liveCheck) {
            if !liveCheck.signedIn { tabs.forgetLive() }
            if liveCheck.signedIn, liveCheck.active { await tabs.followLive(sorts: liveCheck.sorts) }
        }
        .onChange(of: stream != nil, initial: true) { StatusBar.setWhite(stream != nil) }
        .statusBarHidden(fullScreen)
        .persistentSystemOverlays(fullScreen ? .hidden : .automatic)
        // Closed: it is not to start when the channel is opened again.
        .onChange(of: tabs.chats.map(\.id)) {
            if stream == nil {
                watched = nil
                fullScreen = false
            }
        }
        .onChange(of: fullScreen) { turnScreen() }
        .onChange(of: sideways) { if !sideways { fullScreen = false } }
        .sheet(isPresented: $adding) {
            if signsIn { SignInModel.shared.start() }
            signsIn = false
        } content: {
            OpenChannelView(tabs: tabs) { signsIn = true }
        }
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
            if let chat = tabs.current {
                // While another channel plays, this changes to the one shown.
                let watching = stream == chat.id
                Button { watched = watching ? nil : chat.id } label: {
                    Image(systemName: watching ? "play.rectangle.fill" : "play.rectangle")
                        // With those of the menu: 12 points between all that is seen.
                        .padding(.leading, 6).padding(.trailing, 5).frame(height: 44)
                        .contentShape(.rect)
                }
                .accessibilityLabel(watching ? "Show only the chat" : "Watch the stream")
            }
            MainMenu { adding = true }
        }
        .frame(height: 44)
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
                    Circle().fill(.red).frame(width: 6, height: 6).accessibilityLabel("Live")
                }
            }
            .padding(.horizontal, 12)
            .frame(height: 32)
            .background(selected ? Color(model.values.color(\.field)) : .clear, in: .capsule)
            .contentShape([.dragPreview, .contextMenuPreview], .capsule)
            .frame(height: 44)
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
            Text(chat.id).foregroundStyle(selected ? .primary : .secondary)
        }
    }
}
