import SwiftUI

/// The open channels, remembered for the next start.
@MainActor
final class Tabs: ObservableObject {
    @Published private(set) var chats: [Chat] = []
    @Published var selected: String? {
        didSet { UserDefaults.standard.set(selected, forKey: "selected") }
    }

    init() {
        for name in UserDefaults.standard.stringArray(forKey: "channels") ?? [] {
            try? open(name)
        }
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

    private func save() {
        UserDefaults.standard.set(chats.map(\.id), forKey: "channels")
    }
}

struct TabsView: View {
    @ObservedObject var tabs: Tabs
    @State private var adding = false
    @State private var name = ""
    @State private var refused = false
    /// Whether the stream is shown too, not only the chat.
    @AppStorage("watching") private var watching = false
    /// Whether only the stream is shown.
    @State private var fullScreen = false
    /// Whether the screen was turned for that, not the phone.
    @State private var turned = false
    @Environment(\.verticalSizeClass) private var height

    /// The phone is held sideways.
    private var sideways: Bool { height == .compact }

    var body: some View {
        // The same views in both, so that the stream goes on when the phone is
        // turned.
        let layout = sideways ? AnyLayout(HStackLayout(spacing: 0)) : AnyLayout(VStackLayout(spacing: 0))
        layout {
            if watching, let chat = tabs.current {
                PlayerView(channel: chat.id, fills: sideways || fullScreen, fullScreen: $fullScreen)
                    .ignoresSafeArea(.keyboard)
                    .background { if sideways || fullScreen { Color.black.ignoresSafeArea() } }
            }
            if !fullScreen {
                VStack(spacing: 0) {
                    bar
                    Divider()
                    if let chat = tabs.current {
                        ChatView(chat: chat).id(chat.id)
                    } else {
                        ContentUnavailableView {
                            Label("No channels", systemImage: "bubble.left.and.bubble.right")
                        } actions: {
                            Button("Open a channel") { adding = true }.buttonStyle(.borderedProminent)
                        }
                    }
                }
                .frame(width: sideways && watching && tabs.current != nil ? 300 : nil)
            }
        }
        .statusBarHidden(fullScreen)
        .persistentSystemOverlays(fullScreen ? .hidden : .automatic)
        .onChange(of: fullScreen) { turnScreen() }
        .onChange(of: sideways) { if !sideways { fullScreen = false } }
        .alert("Open a channel", isPresented: $adding) {
            TextField("Name or link", text: $name)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
            Button("Cancel", role: .cancel) { name = "" }
            Button("Open") {
                do { try tabs.open(name) } catch { refused = true }
                name = ""
            }
        }
        .alert("That is not the name of a Twitch channel.", isPresented: $refused) {}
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
            AccountButton()
            ScrollViewReader { scroller in
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 4) {
                        ForEach(tabs.chats) { tab($0) }
                    }
                    .padding(.horizontal, 8)
                }
                .onChange(of: tabs.selected, initial: true) {
                    scroller.scrollTo(tabs.selected)
                }
            }
            if tabs.current != nil {
                Button { watching.toggle() } label: {
                    Image(systemName: watching ? "play.rectangle.fill" : "play.rectangle").frame(width: 44, height: 44)
                }
                .accessibilityLabel(watching ? "Show only the chat" : "Watch the stream")
            }
            Button { adding = true } label: {
                Image(systemName: "plus").frame(width: 44, height: 44)
            }
            .accessibilityLabel("Open a channel")
        }
        .frame(height: 44)
    }

    private func tab(_ chat: Chat) -> some View {
        let selected = chat.id == tabs.selected
        return Button { tabs.selected = chat.id } label: {
            Text(chat.id)
                .font(.subheadline.weight(selected ? .semibold : .regular))
                .foregroundStyle(selected ? .primary : .secondary)
                .padding(.horizontal, 12)
                .frame(height: 32)
                .background(selected ? Color(.secondarySystemFill) : .clear, in: .capsule)
                .frame(height: 44)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .contextMenu {
            Button("Close", systemImage: "xmark", role: .destructive) { tabs.close(chat) }
        }
        .id(chat.id)
    }
}
