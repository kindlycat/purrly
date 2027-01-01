import SwiftUI

struct SettingsView: View {
    /// Called before they close, to sign in then.
    let signIn: () -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            SettingsForm(title: "Settings") {
                Section {
                    NavigationLink { AppearancePage() } label: { Label("Appearance", systemImage: "paintbrush") }
                    NavigationLink { ChatPage() } label: { Label("Chat", systemImage: "bubble.left.and.bubble.right") }
                    NavigationLink { PreviewsPage() } label: { Label("Previews", systemImage: "photo") }
                    NavigationLink { EmotesPage() } label: { Label("Emotes", systemImage: "face.smiling") }
                    NavigationLink { PlayerPage() } label: { Label("Player", systemImage: "play.rectangle") }
                }
                if case .signedIn = AccountModel.shared.state {
                    Section {
                        NavigationLink {
                            BlockedUsersView {
                                signIn()
                                dismiss()
                            }
                        } label: { Label("Blocked users", systemImage: "hand.raised") }
                    }
                }
                Section {
                    NavigationLink { StoragePage() } label: { Label("Storage", systemImage: "internaldrive") }
                    NavigationLink { AboutPage() } label: { Label("About", systemImage: "info.circle") }
                }
            }
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
            }
        }
        .sheetColors()
    }
}

/// A page of the settings.
private struct SettingsForm<Content: View>: View {
    let title: LocalizedStringKey
    @ViewBuilder let content: Content
    @ObservedObject private var model = PreferencesModel.shared

    var body: some View {
        Form {
            Group { content }
                .listRowBackground(Color(model.values.color(\.field)))
        }
        .scrollContentBackground(.hidden)
        .settingsBackground()
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
    }
}

private extension View {
    /// The color of the sheet, which the system covers with its own on pages opened from the first one.
    func settingsBackground() -> some View {
        background(Color(PreferencesModel.shared.values.color(\.popup)))
    }
}

private struct AppearancePage: View {
    @ObservedObject private var model = PreferencesModel.shared

    var body: some View {
        SettingsForm(title: "Appearance") {
            Section("Text") {
                Stepper("Font size: \(Int(model.values.fontSize))", value: $model.values.fontSize, in: 10...30)
            }
            Section("Theme") {
                Picker("Color scheme", selection: $model.values.scheme) {
                    Text("Auto").tag(Preferences.Scheme.auto)
                    Text("Light").tag(Preferences.Scheme.light)
                    Text("Dark").tag(Preferences.Scheme.dark)
                }
                Picker("Light theme", selection: $model.values.lightTheme) {
                    ForEach(Theme.light, id: \.self) { Text(verbatim: $0.palette.name).tag($0) }
                }
                Picker("Dark theme", selection: $model.values.darkTheme) {
                    ForEach(Theme.dark, id: \.self) { Text(verbatim: $0.palette.name).tag($0) }
                }
            }
            Section("Highlights") {
                Toggle("Highlight mentions", isOn: $model.values.highlightsMentions)
                if model.values.highlightsMentions { color($model.values.mentionColor, \.red) }
                Toggle("Highlight my messages", isOn: $model.values.highlightsOwn)
                if model.values.highlightsOwn { color($model.values.ownColor, \.green) }
            }
            Section {
                Toggle("Keep online channels first", isOn: $model.values.liveFirst)
            } header: {
                Text("Tabs")
            } footer: {
                Text("Needs an account. A tab moves to the end of the online ones when its channel goes online or offline.")
            }
        }
    }

    /// Chooses a colour. `standard` is the one of the theme.
    private func color(_ chosen: Binding<RGB?>, _ standard: KeyPath<ThemeColors, UInt32>) -> some View {
        HStack {
            let shown = Binding {
                Color(chosen.wrappedValue?.color ?? model.values.color(standard))
            } set: { chosen.wrappedValue = RGB($0) }
            ColorPicker("Color", selection: shown, supportsOpacity: false)
            if chosen.wrappedValue != nil {
                Button("Reset", systemImage: "arrow.uturn.backward") { chosen.wrappedValue = nil }
                    .labelStyle(.iconOnly)
                    .buttonStyle(.borderless)
            }
        }
    }
}

private struct ChatPage: View {
    @ObservedObject private var model = PreferencesModel.shared

    var body: some View {
        SettingsForm(title: "Chat") {
            Section("Messages") {
                Toggle("Lines between messages", isOn: $model.values.lines)
                Toggle("Alternating background colors", isOn: $model.values.alternates)
                Toggle("Compact messages", isOn: $model.values.compact)
                Toggle("Username colors in mentions", isOn: $model.values.colorsMentions)
                Toggle("Adjust nickname colors", isOn: $model.values.adjustsNames)
                Picker("Usernames", selection: $model.values.names) {
                    Text("Display name (login)").tag(Preferences.NameStyle.both)
                    Text("Display name").tag(Preferences.NameStyle.displayName)
                    Text("Login").tag(Preferences.NameStyle.login)
                }
                Picker("Timestamps", selection: $model.values.time) {
                    ForEach(TimeStyle.allCases, id: \.self) { style in
                        if let example = style.example { Text(verbatim: example).tag(style) } else { Text("Off").tag(style) }
                    }
                }
                Picker("Messages kept", selection: $model.values.maxRows) {
                    ForEach([200, 500, 1000, 2000, 5000], id: \.self) { Text($0, format: .number).tag($0) }
                }
            }
            Section {
                Toggle("Play a sound when mentioned", isOn: $model.values.mentionSound)
            } header: {
                Text("Mentions")
            } footer: {
                Text("For channels that are open but not on the screen.")
            }
            Section {
                Toggle("Allow duplicate messages", isOn: $model.values.allowsDuplicates)
            } header: {
                Text("Sending")
            } footer: {
                Text("Duplicates get past Twitch's check for repeated messages.")
            }
            Section("Screen") {
                Toggle("Keep the screen on", isOn: $model.values.keepsScreenOn)
            }
        }
    }
}

private struct PreviewsPage: View {
    @ObservedObject private var model = PreferencesModel.shared

    var body: some View {
        SettingsForm(title: "Previews") {
            Section {
                Toggle("Preview images", isOn: $model.values.previewsImages)
                if model.values.previewsImages {
                    Picker("Max image size", selection: $model.values.maxImageSize) {
                        ForEach([1, 2, 5, 10, 20, 50, 100], id: \.self) { Text("\($0) MB").tag($0) }
                    }
                }
                Toggle("Preview clips", isOn: $model.values.previewsClips)
                if model.values.previewsImages || model.values.previewsClips {
                    Toggle("Tap to show previews", isOn: $model.values.previewsOnTap)
                }
            } footer: {
                Text("With image previews, every link shown in the chat is checked for an image, so its site sees your IP address. Turn on “Tap to show previews” to prevent that. Clips need an account.")
            }
        }
    }
}

private struct EmotesPage: View {
    @ObservedObject private var model = PreferencesModel.shared

    var body: some View {
        SettingsForm(title: "Emotes") {
            Section {
                Toggle("Animate emotes", isOn: $model.values.animatesEmotes)
            }
            Section {
                Toggle("Enable proxy", isOn: $model.values.usesProxy)
            } header: {
                Text("Proxy")
            } footer: {
                Text("The proxy is for 7TV, BetterTTV and FrankerFaceZ.")
            }
        }
    }
}

private struct PlayerPage: View {
    @AppStorage(PlayerKind.key) private var player = PlayerKind.twitch
    @AppStorage(playerStyleKey) private var stylesPlayer = false
    @AppStorage(showsDelayKey) private var showsDelay = true
    @AppStorage(Watching.showKey) private var showsPlayer = true
    @AppStorage(Watching.autoKey) private var opensStreams = true
    @AppStorage(NativePlayer.limitKey) private var qualityLimit = NativePlayer.defaultLimit
    @AppStorage(NativePlayer.cellularLimitKey) private var cellularQualityLimit = NativePlayer.defaultLimit

    var body: some View {
        SettingsForm(title: "Player") {
            Section {
                Toggle("Show player", isOn: $showsPlayer)
                if showsPlayer { Toggle("Auto-open stream", isOn: $opensStreams) }
            } footer: {
                if showsPlayer { Text("Opens the player when the channel of the current tab goes live. Needs an account.") }
            }
            if showsPlayer {
                Section {
                    Picker("Player", selection: $player) {
                        Text("Twitch").tag(PlayerKind.twitch)
                        Text("Native").tag(PlayerKind.native)
                    }
                    .pickerStyle(.inline)
                    .labelsHidden()
                }
                if player == .twitch {
                    Section("Overlay") {
                        Toggle("Restyle Twitch's overlay", isOn: $stylesPlayer)
                        if stylesPlayer { Toggle("Show delay", isOn: $showsDelay) }
                    }
                } else {
                    Section("Overlay") { Toggle("Show delay", isOn: $showsDelay) }
                    Section {
                        limit("Wi-Fi", $qualityLimit)
                        limit("Cellular", $cellularQualityLimit)
                    } header: {
                        Text("Max auto quality")
                    } footer: {
                        Text("With the quality set to Auto, the player lowers it while the connection is slow.")
                    }
                }
            }
        }
    }

    private func limit(_ title: LocalizedStringKey, _ chosen: Binding<Int>) -> some View {
        Picker(title, selection: chosen) {
            Text("Best").tag(NativePlayer.best)
            ForEach([1080, 720, 480, 360], id: \.self) { Text(verbatim: "\($0)p").tag($0) }
        }
    }
}

private struct StoragePage: View {
    /// In bytes. `nil` until it is known.
    @State private var size: UInt64?
    @State private var cleared = false

    var body: some View {
        SettingsForm(title: "Storage") {
            Section {
                LabeledContent("Cache") {
                    if let size { Text(Int64(size), format: .byteCount(style: .file, spellsOutZero: false)) }
                }
                Button(cleared ? "Cache cleared" : "Clear cache") {
                    cleared = true
                    Task {
                        await clearCache()
                        size = await client.cacheSize()
                    }
                }
                .disabled(cleared)
            } footer: {
                Text("Saved emotes, badges, avatars and previews, downloaded again when needed.")
            }
        }
        .task { size = await client.cacheSize() }
    }

    /// The sign-ins and the cache of the web pages stay.
    private func clearCache() async {
        await client.clearCache()
        Previews.shared.clear()
        Pictures.shared.tryMissingAgain()
        URLCache.shared.removeAllCachedResponses()
        let files = FileManager.default
        for copy in (try? files.contentsOfDirectory(at: files.temporaryDirectory, includingPropertiesForKeys: nil)) ?? [] {
            try? files.removeItem(at: copy)
        }
    }
}

private struct AboutPage: View {
    var body: some View {
        SettingsForm(title: "About") {
            Section {
                Link("Source code on GitHub", destination: URL(string: "https://github.com/kindlycat/purrly")!)
                Link("Privacy policy", destination: URL(string: "https://kindlycat.github.io/purrly/privacy.html")!)
                Link("Twitch's terms of service", destination: URL(string: "https://www.twitch.tv/p/legal/terms-of-service/")!)
            } header: {
                VStack(spacing: 4) {
                    Image("Logo")
                        .resizable()
                        .frame(width: 80, height: 80)
                        .clipShape(.rect(cornerRadius: 18, style: .continuous))
                        .accessibilityHidden(true)
                        .padding(.bottom, 8)
                    Text(verbatim: "Purrly").font(.title2.bold()).foregroundStyle(.primary)
                    Text("Version \(version) (\(build))").font(.subheadline).foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity)
                .padding(.bottom, 20)
                // Headers are in capitals on some versions of iOS.
                .textCase(nil)
            }
        }
    }

    private var version: String { info("CFBundleShortVersionString") }
    private var build: String { info("CFBundleVersion") }

    private func info(_ key: String) -> String { Bundle.main.infoDictionary?[key] as? String ?? "" }
}

private extension TimeStyle {
    /// A time that looks different in each style.
    var example: String? {
        let date = Calendar.current.date(bySettingHour: 9, minute: 5, second: 7, of: .now) ?? .now
        return text(UInt64(date.timeIntervalSince1970 * 1000))
    }
}

/// The users the account blocked, to unblock them. Their messages are not there
/// to do it from.
private struct BlockedUsersView: View {
    let signIn: () -> Void
    /// `nil` until they are loaded.
    @State private var users: [Blocked]?
    @State private var problem: ModerationError?
    @ObservedObject private var model = PreferencesModel.shared

    var body: some View {
        List {
            ForEach(users ?? [], id: \.userId) { user in
                HStack {
                    Text(verbatim: user.name.isEmpty ? user.login : user.name)
                    Spacer()
                    Button("Unblock") { unblock(user) }
                        .buttonStyle(.borderless)
                }
                .listRowBackground(Color(model.values.color(\.field)))
            }
        }
        .scrollContentBackground(.hidden)
        .settingsBackground()
        .overlay {
            if let problem {
                VStack(spacing: 12) {
                    Text(problem.explanation).multilineTextAlignment(.center)
                    if problem == .SignedOut || problem == .NotAllowed {
                        Button("Sign in", action: signIn)
                    }
                }
                .padding()
            } else if users == nil {
                ProgressView()
            } else if users?.isEmpty == true {
                Text("You have blocked nobody.").foregroundStyle(.secondary)
            }
        }
        .navigationTitle("Blocked users")
        .task { await load() }
    }

    private func load() async {
        do {
            users = try await client.blockedUsers()
        } catch {
            problem = error as? ModerationError ?? .Failed
        }
    }

    private func unblock(_ user: Blocked) {
        Task {
            do {
                try await client.setBlocked(userId: user.userId, login: user.login, blocked: false)
                users?.removeAll { $0.userId == user.userId }
            } catch {
                problem = error as? ModerationError ?? .Failed
            }
        }
    }
}
