import SwiftUI

/// The channels that the user follows. Kept while the app runs, so that they are
/// there at once the next time.
@MainActor
final class Follows: ObservableObject {
    static let shared = Follows()
    /// Those that are live. `nil` until they are known.
    @Published private(set) var live: [LiveChannel]?
    /// All of them, by name. `nil` until they are known.
    @Published private(set) var all: [FollowedChannel]?
    /// Whether some of it could not be loaded.
    @Published private(set) var failed = false
    /// Whose they are.
    private var login: String?
    private var loaded: Date?
    private var allLoaded: Date?
    private var loading: Task<Void, Never>?
    /// Whether `loading` is for all of them.
    private var loadingAll = false

    /// Loads those of the account `login`, unless that was done just now.
    func show(for login: String) async {
        if self.login != login {
            (self.login, live, all, failed) = (login, nil, nil, false)
            (loaded, allLoaded, loading) = (nil, nil, nil)
        }
        if let loaded, -loaded.timeIntervalSinceNow < 60 { return }
        // Who is followed changes less often than who is live.
        await load(all: allLoaded.map { -$0.timeIntervalSinceNow > 600 } ?? true)
    }

    func load(all loadsAll: Bool = true) async {
        if let loading {
            if loadingAll || !loadsAll { return await loading.value }
            // It would leave out who was followed since. The new one has all it has.
            loading.cancel()
        }
        let login = login
        let task = Task {
            async let some = try? client.liveFollows()
            async let every = loadsAll ? try? client.allFollows() : nil
            let live = await some
            // Another account is used by now, or another load has taken over.
            guard login == self.login, !Task.isCancelled else { return }
            // Shown at once: the others may take longer.
            if let live { self.live = live }
            let all = await every
            guard login == self.login, !Task.isCancelled else { return }
            if let all { (self.all, allLoaded) = (all, .now) }
            failed = live == nil || (loadsAll && all == nil)
            loaded = failed ? nil : .now
            loading = nil
        }
        (loading, loadingAll) = (task, loadsAll)
        await task.value
    }
}

/// The search for channels. The list follows it, not the text field, so that
/// typing does not wait for the list.
@MainActor
private final class ChannelSearch: ObservableObject {
    /// What to show channels for: what was typed, once there is a short pause.
    @Published private(set) var query = ""
    /// What Twitch found, for `foundQuery`.
    @Published private(set) var found: [ChannelSuggestion] = []
    /// To load more of them, if there are more.
    @Published private(set) var next: String?
    @Published private(set) var moreFailed = false
    /// The channels that were last opened from a search, the latest first.
    @Published private(set) var recent = UserDefaults.standard.stringArray(forKey: recentKey) ?? []
    private var foundQuery = ""

    private static let recentKey = "searched"
    private static let maxRecent = 5

    /// To be cancelled when something else is typed.
    func show(_ text: String, searches: Bool) async {
        guard !text.isEmpty else { return (query, found, next, moreFailed) = ("", [], nil, false) }
        do { try await Task.sleep(for: .milliseconds(120)) } catch { return }
        if query != text { query = text }
        // A link needs no search, and one letter fits too much.
        guard searches, text.count > 1, !text.contains("/") else { return (found, next) = ([], nil) }
        do { try await Task.sleep(for: .milliseconds(180)) } catch { return }
        let first = try? await client.searchChannels(query: text, after: nil)
        guard !Task.isCancelled else { return }
        (found, next, foundQuery, moreFailed) = (first?.channels ?? [], first?.next, text, false)
    }

    func loadMore() async {
        guard let next else { return }
        moreFailed = false
        let query = foundQuery
        let more = try? await client.searchChannels(query: query, after: next)
        // Something else was found meanwhile, or this is no longer shown.
        guard !Task.isCancelled, query == foundQuery, next == self.next else { return }
        guard let more else { return moreFailed = true }
        let known = Set(found.map(\.login))
        found += more.channels.filter { !known.contains($0.login) }
        self.next = more.next
    }

    func remember(_ login: String) { keep([login] + recent.filter { $0 != login }) }

    func forget(_ login: String) { keep(recent.filter { $0 != login }) }

    func forgetAll() { keep([]) }

    private func keep(_ logins: [String]) {
        recent = Array(logins.prefix(Self.maxRecent))
        UserDefaults.standard.set(recent, forKey: Self.recentKey)
    }
}

/// Opens a channel by its name, one of those a search finds, or one of the
/// followed ones.
struct OpenChannelView: View {
    let tabs: Tabs
    /// The user wants to sign in. Called before the view closes.
    let signIn: () -> Void
    @ObservedObject private var account = AccountModel.shared
    @StateObject private var search = ChannelSearch()
    @State private var text = ""
    @State private var refused = false
    @Environment(\.dismiss) private var dismiss

    private var name: String { text.trimmingCharacters(in: .whitespacesAndNewlines) }

    private var login: String? {
        if case .signedIn(let login, _) = account.state { login } else { nil }
    }

    var body: some View {
        NavigationStack {
            ChannelList(login: login, search: search, open: open) {
                signIn()
                dismiss()
            }
            // Not made again for every letter.
            .equatable()
            .navigationTitle("Open a channel")
            .navigationBarTitleDisplayMode(.inline)
        }
        .keepsTitleWhileSearching()
        .sheetColors()
        .searchable(text: $text, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search channels")
        // The button next to the field is enough to start over. SwiftUI has no way
        // to say so, and overrides what `appearance` says.
        .onReceive(NotificationCenter.default.publisher(for: UITextField.textDidBeginEditingNotification)) {
            ($0.object as? UISearchTextField)?.clearButtonMode = .never
        }
        .textInputAutocapitalization(.never)
        .autocorrectionDisabled()
        .submitLabel(.go)
        .onSubmit(of: .search) { open(name, searched: true) }
        .alert("That is not the name of a Twitch channel.", isPresented: $refused) {}
        .task(id: login) {
            if let login { await Follows.shared.show(for: login) }
        }
        .task(id: name) { await search.show(name, searches: login != nil) }
        // To make room for the alert that says so.
        .onChange(of: account.state) { if account.state == .expired { dismiss() } }
    }

    private func open(_ name: String, searched: Bool) {
        guard !name.isEmpty else { return }
        do {
            try tabs.open(name)
            // The name of the channel, also when a link was typed.
            if searched, let login = tabs.current?.id { search.remember(login) }
            dismiss()
        } catch {
            refused = true
        }
    }
}

private struct ChannelList: View, Equatable {
    let login: String?
    @ObservedObject var search: ChannelSearch
    let open: (_ name: String, _ searched: Bool) -> Void
    let signIn: () -> Void
    @ObservedObject private var follows = Follows.shared

    init(
        login: String?, search: ChannelSearch, open: @escaping (_ name: String, _ searched: Bool) -> Void,
        signIn: @escaping () -> Void
    ) {
        (self.login, self.search, self.open, self.signIn) = (login, search, open, signIn)
    }

    /// The functions are always the same.
    nonisolated static func == (a: Self, b: Self) -> Bool { a.login == b.login }

    /// What there is to show for the query, without repeating a channel.
    private struct Content {
        var live: [LiveChannel] = []
        var others: [FollowedChannel] = []
        var found: [ChannelSuggestion] = []
    }

    private var content: Content {
        guard login != nil else { return Content() }
        let query = search.query
        func fits(_ login: String, _ name: String) -> Bool {
            query.isEmpty || login.range(of: query, options: .caseInsensitive) != nil
                || name.range(of: query, options: .caseInsensitive) != nil
        }
        let live = follows.live ?? []
        let areLive = Set(live.map(\.login))
        var content = Content()
        content.live = live.filter { fits($0.login, $0.name) }
        content.others = (follows.all ?? []).filter { !areLive.contains($0.login) && fits($0.login, $0.name) }
        if !query.isEmpty {
            let shown = Set(content.live.map(\.login) + content.others.map(\.login))
            content.found = search.found.filter { !shown.contains($0.login) }
        }
        return content
    }

    var body: some View {
        let content = content, searched = !search.query.isEmpty
        List {
            Group {
                if searched {
                    Button { open(search.query, true) } label: {
                        Label { Text("Open \(search.query)").lineLimit(1) } icon: { Image(systemName: "arrow.right.circle") }
                    }
                } else if !search.recent.isEmpty {
                    recent
                    // Not over the list, where it would take the taps.
                    if hasNoFollows { state.frame(maxWidth: .infinity).listRowSeparator(.hidden) }
                }
                if !content.live.isEmpty {
                    Section("Live channels you follow") {
                        ForEach(content.live, id: \.login) { channel in
                            Button { open(channel.login, searched) } label: { LiveChannelRow(channel: channel) }
                                .buttonStyle(.plain)
                        }
                    }
                }
                if !content.others.isEmpty {
                    // Without the live ones, if it is known who they are.
                    Section(follows.live == nil ? "Channels you follow" : "Offline channels you follow") {
                        ForEach(content.others, id: \.login) { channel in
                            Button { open(channel.login, searched) } label: {
                                ChannelRow(name: channel.name, picture: channel.picture)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
                if follows.failed, !(content.live.isEmpty && content.others.isEmpty) {
                    Text("The list could not be updated. Pull down to try again.")
                        .font(.footnote)
                        .foregroundStyle(Color(PreferencesModel.shared.values.color(\.muted)))
                }
                if searched, !content.found.isEmpty || search.next != nil {
                    Section("Channels") {
                        ForEach(content.found, id: \.login) { channel in
                            Button { open(channel.login, true) } label: {
                                ChannelRow(
                                    name: channel.name, picture: channel.picture, game: channel.live ? channel.game : "",
                                    live: channel.live)
                            }
                            .buttonStyle(.plain)
                        }
                        if let next = search.next { more(next) }
                    }
                }
            }
            .listRowBackground(Color.clear)
        }
        .listStyle(.plain)
        .scrollContentBackground(.hidden)
        .refreshable { if login != nil { await follows.load() } }
        .overlay { if !searched, search.recent.isEmpty, hasNoFollows { state } }
        // Nothing moves when the keyboard opens. It closes to show what it covers.
        .ignoresSafeArea(.keyboard)
        .scrollDismissesKeyboard(.immediately)
    }

    /// Loads more once it is scrolled to.
    @ViewBuilder private func more(_ next: String) -> some View {
        if search.moreFailed {
            Button("Load more") { Task { await search.loadMore() } }
        } else {
            ProgressView()
                .frame(maxWidth: .infinity)
                // Otherwise it does not turn when it is shown again.
                .id(next)
                .task(id: next) { await search.loadMore() }
        }
    }

    private var recent: some View {
        Section {
            ScrollView(.horizontal) {
                HStack(spacing: 8) {
                    ForEach(search.recent, id: \.self) { login in
                        Button { open(login, true) } label: {
                            Text(verbatim: login)
                                .font(.subheadline)
                                .padding(.horizontal, 12)
                                .frame(height: 34)
                                .background(Color(PreferencesModel.shared.values.color(\.field)), in: .capsule)
                                .contentShape(.capsule)
                        }
                        .buttonStyle(.plain)
                        .contextMenu {
                            Button("Remove", systemImage: "trash", role: .destructive) { search.forget(login) }
                        }
                    }
                }
                .padding(.horizontal, 16)
            }
            .scrollIndicators(.hidden)
            .listRowInsets(EdgeInsets(top: 8, leading: 0, bottom: 8, trailing: 0))
            .listRowSeparator(.hidden)
        } header: {
            HStack {
                Text("Recent searches")
                Spacer()
                Button("Clear") { search.forgetAll() }.font(.footnote).buttonStyle(.borderless)
            }
        }
    }

    private var hasNoFollows: Bool {
        login == nil || (follows.live ?? []).isEmpty && (follows.all ?? []).isEmpty
    }

    /// What is shown while there are no channels.
    @ViewBuilder private var state: some View {
        if login == nil {
            ContentUnavailableView {
                Label("Channels you follow", systemImage: "heart")
            } description: {
                Text("Sign in to see them.")
            } actions: {
                Button("Sign in to Twitch", action: signIn).buttonStyle(.borderedProminent)
                    .foregroundStyle(Color(PreferencesModel.shared.values.color(\.popup)))
            }
        } else if follows.failed {
            ContentUnavailableView {
                Label("The channels you follow could not be loaded", systemImage: "wifi.exclamationmark")
            } actions: {
                Button("Try again") { Task { await follows.load() } }.buttonStyle(.borderedProminent)
                    .foregroundStyle(Color(PreferencesModel.shared.values.color(\.popup)))
            }
        } else if follows.all != nil {
            ContentUnavailableView("You do not follow any channels", systemImage: "heart")
                // The list below can still be pulled down.
                .allowsHitTesting(false)
        } else {
            ProgressView()
        }
    }
}

private extension View {
    /// Otherwise the list moves up when the search begins.
    @ViewBuilder func keepsTitleWhileSearching() -> some View {
        if #available(iOS 17.1, *) {
            searchPresentationToolbarBehavior(.avoidHidingContent)
        } else {
            self
        }
    }
}

private struct LiveChannelRow: View {
    let channel: LiveChannel

    var body: some View {
        HStack(spacing: 12) {
            StreamPicture(address: channel.picture)
                .frame(width: 112, height: 63)
                .clipShape(.rect(cornerRadius: 6))
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 4) {
                    Text(verbatim: channel.name).font(.subheadline.weight(.semibold))
                    Spacer(minLength: 4)
                    Circle().fill(Color(PreferencesModel.shared.values.color(\.red))).frame(width: 6, height: 6)
                    Text(Int(channel.viewers), format: .number.notation(.compactName))
                        .font(.caption)
                        .monospacedDigit()
                        .foregroundStyle(Color(PreferencesModel.shared.values.color(\.muted)))
                        .fixedSize()
                        .accessibilityLabel("\(Int(channel.viewers)) viewers")
                }
                Text(verbatim: channel.title).font(.footnote)
                if !channel.game.isEmpty {
                    Text(verbatim: channel.game).font(.caption).foregroundStyle(Color(PreferencesModel.shared.values.color(\.muted)))
                }
            }
            .lineLimit(1)
        }
        .contentShape(.rect)
        .accessibilityElement(children: .combine)
    }
}

private struct ChannelRow: View {
    let name: String
    let picture: String
    var game = ""
    var live = false

    var body: some View {
        HStack(spacing: 12) {
            StreamPicture(address: picture)
                .frame(width: 36, height: 36)
                .clipShape(.circle)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: name).font(.subheadline.weight(.semibold))
                if !game.isEmpty {
                    Text(verbatim: game).font(.caption).foregroundStyle(Color(PreferencesModel.shared.values.color(\.muted)))
                }
            }
            .lineLimit(1)
            Spacer(minLength: 4)
            if live {
                Circle().fill(Color(PreferencesModel.shared.values.color(\.red))).frame(width: 6, height: 6).accessibilityLabel("Live")
            }
        }
        .contentShape(.rect)
        .accessibilityElement(children: .combine)
    }
}

/// A recent picture of a stream, or that of a channel. Not kept with the emotes: it changes every few
/// minutes.
private struct StreamPicture: View {
    let address: String
    @State private var image: UIImage?

    var body: some View {
        ZStack {
            Color(PreferencesModel.shared.values.color(\.field))
            if let image { Image(uiImage: image).resizable().scaledToFill() }
        }
        .accessibilityHidden(true)
        .task(id: address) {
            guard let url = URL(string: address),
                  let (data, _) = try? await URLSession.shared.data(from: url),
                  let loaded = await UIImage(data: data)?.byPreparingForDisplay()
            else { return }
            image = loaded
        }
    }
}
