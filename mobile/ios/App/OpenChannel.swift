import SwiftUI

/// The channels that the user follows and that are live. Kept while the app
/// runs, so that they are there at once the next time.
@MainActor
final class LiveFollows: ObservableObject {
    static let shared = LiveFollows()
    /// `nil` until they are known.
    @Published private(set) var channels: [LiveChannel]?
    @Published private(set) var failed = false
    /// Whose they are.
    private var login: String?
    private var loaded: Date?
    private var loading: Task<Void, Never>?

    /// Loads those of the account `login`, unless that was done just now.
    func show(for login: String) async {
        if self.login != login {
            (self.login, channels, failed, loaded, loading) = (login, nil, false, nil, nil)
        }
        if let loaded, -loaded.timeIntervalSinceNow < 60 { return }
        await load()
    }

    func load() async {
        if let loading { return await loading.value }
        let login = login
        let task = Task {
            let found = try? await client.liveFollows()
            // Another account is used by now.
            guard login == self.login else { return }
            failed = found == nil
            if let found { (channels, loaded) = (found, .now) }
            loading = nil
        }
        loading = task
        await task.value
    }
}

/// Opens a channel by its name, one of those suggested for it, or one of the
/// followed ones that are live.
struct OpenChannelView: View {
    let tabs: Tabs
    /// The user wants to sign in. Called before the view closes.
    let signIn: () -> Void
    @ObservedObject private var account = AccountModel.shared
    @ObservedObject private var follows = LiveFollows.shared
    @State private var text = ""
    @State private var refused = false
    /// What the search found, for what was typed last or shortly before.
    @State private var found: [ChannelSuggestion] = []
    @Environment(\.dismiss) private var dismiss

    private var name: String { text.trimmingCharacters(in: .whitespacesAndNewlines) }

    private var login: String? {
        if case .signedIn(let login, _) = account.state { login } else { nil }
    }

    /// Those that fit what was typed.
    private var channels: [LiveChannel] {
        guard login != nil, let all = follows.channels else { return [] }
        guard !name.isEmpty else { return all }
        return all.filter { $0.login.localizedStandardContains(name) || $0.name.localizedStandardContains(name) }
    }

    /// Without those that are shown above them.
    private var suggestions: [ChannelSuggestion] {
        guard login != nil, !name.isEmpty else { return [] }
        let shown = Set(channels.map(\.login))
        return found.filter { !shown.contains($0.login) }
    }

    private func search() async {
        // A link needs no search, and one letter fits too much.
        guard login != nil, name.count > 1, !name.contains("/") else { return found = [] }
        // Not at every letter.
        do { try await Task.sleep(for: .milliseconds(300)) } catch { return }
        let channels = try? await client.searchChannels(query: name)
        if !Task.isCancelled { found = channels ?? [] }
    }

    var body: some View {
        NavigationStack {
            list
                .navigationTitle("Open a channel")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                }
        }
        .keepsTitleWhileSearching()
        .searchable(text: $text, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search channels")
        .textInputAutocapitalization(.never)
        .autocorrectionDisabled()
        .submitLabel(.go)
        .onSubmit(of: .search) { open(name) }
        .alert("That is not the name of a Twitch channel.", isPresented: $refused) {}
        .task(id: login) {
            if let login { await follows.show(for: login) }
        }
        .task(id: name) { await search() }
        // To make room for the alert that says so.
        .onChange(of: account.state) { if account.state == .expired { dismiss() } }
    }

    private var list: some View {
        List {
            if !name.isEmpty {
                Button { open(name) } label: {
                    Label { Text("Open \(name)").lineLimit(1) } icon: { Image(systemName: "arrow.right.circle") }
                }
            }
            if !channels.isEmpty {
                Section {
                    ForEach(channels, id: \.login) { channel in
                        Button { open(channel.login) } label: { LiveChannelRow(channel: channel) }
                            .buttonStyle(.plain)
                    }
                } header: {
                    Text("Live channels you follow")
                } footer: {
                    if follows.failed { Text("The list could not be updated. Pull down to try again.") }
                }
            }
            if !suggestions.isEmpty {
                Section("Channels") {
                    ForEach(suggestions, id: \.login) { channel in
                        Button { open(channel.login) } label: { SuggestionRow(channel: channel) }
                            .buttonStyle(.plain)
                    }
                }
            }
        }
        .listStyle(.plain)
        .refreshable { if login != nil { await follows.load() } }
        .overlay { if name.isEmpty { state } }
        // Nothing moves when the keyboard opens. It closes to show what it covers.
        .ignoresSafeArea(.keyboard)
        .scrollDismissesKeyboard(.immediately)
    }

    /// What is shown while there are no channels.
    @ViewBuilder private var state: some View {
        if login == nil {
            ContentUnavailableView {
                Label("Channels you follow", systemImage: "heart")
            } description: {
                Text("Sign in to see which of them are live.")
            } actions: {
                Button("Sign in to Twitch") {
                    signIn()
                    dismiss()
                }
                .buttonStyle(.borderedProminent)
            }
        } else if let channels = follows.channels {
            if channels.isEmpty {
                ContentUnavailableView("No channels you follow are live", systemImage: "moon.zzz")
                    // The list below can still be pulled down.
                    .allowsHitTesting(false)
            }
        } else if follows.failed {
            ContentUnavailableView {
                Label("The channels you follow could not be loaded", systemImage: "wifi.exclamationmark")
            } actions: {
                Button("Try again") { Task { await follows.load() } }.buttonStyle(.borderedProminent)
            }
        } else {
            ProgressView()
        }
    }

    private func open(_ name: String) {
        guard !name.isEmpty else { return }
        do {
            try tabs.open(name)
            dismiss()
        } catch {
            refused = true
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
                    Circle().fill(.red).frame(width: 6, height: 6)
                    Text(Int(channel.viewers), format: .number.notation(.compactName))
                        .font(.caption)
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                        .fixedSize()
                        .accessibilityLabel("\(Int(channel.viewers)) viewers")
                }
                Text(verbatim: channel.title).font(.footnote)
                if !channel.game.isEmpty {
                    Text(verbatim: channel.game).font(.caption).foregroundStyle(.secondary)
                }
            }
            .lineLimit(1)
        }
        .contentShape(.rect)
        .accessibilityElement(children: .combine)
    }
}

private struct SuggestionRow: View {
    let channel: ChannelSuggestion

    var body: some View {
        HStack(spacing: 12) {
            StreamPicture(address: channel.picture)
                .frame(width: 36, height: 36)
                .clipShape(.circle)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: channel.name).font(.subheadline.weight(.semibold))
                if channel.live, !channel.game.isEmpty {
                    Text(verbatim: channel.game).font(.caption).foregroundStyle(.secondary)
                }
            }
            .lineLimit(1)
            Spacer(minLength: 4)
            if channel.live {
                Circle().fill(.red).frame(width: 6, height: 6).accessibilityLabel("Live")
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
            Color(.secondarySystemFill)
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
