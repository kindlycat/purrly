import SwiftUI

struct SettingsView: View {
    @AppStorage(PlayerKind.key) private var player = PlayerKind.twitch
    @AppStorage(playerStyleKey) private var stylesPlayer = false
    @AppStorage(NativePlayer.qualityKey) private var quality = NativePlayer.defaultQuality
    @ObservedObject private var model = PreferencesModel.shared
    /// The address of the proxy as it is typed.
    @State private var proxy = PreferencesModel.shared.values.proxy
    @Environment(\.dismiss) private var dismiss

    /// Some channels have others, which can be chosen in the player.
    private var qualities: [Int] {
        Set(NativePlayer.qualities + [quality]).sorted(by: >)
    }

    var body: some View {
        NavigationStack {
            Form {
                look
                tabs
                messages
                previews
                sending
                emotes
                playerSection
            }
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
            }
        }
        .onDisappear(perform: useProxy)
    }

    @ViewBuilder private var look: some View {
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
                ForEach(Theme.light, id: \.self) { Text(verbatim: $0.name).tag($0) }
            }
            Picker("Dark theme", selection: $model.values.darkTheme) {
                ForEach(Theme.dark, id: \.self) { Text(verbatim: $0.name).tag($0) }
            }
        }
        Section("Highlights") {
            Toggle("Highlight mentions", isOn: $model.values.highlightsMentions)
            if model.values.highlightsMentions { color($model.values.mentionColor, \.red) }
            Toggle("Highlight my messages", isOn: $model.values.highlightsOwn)
            if model.values.highlightsOwn { color($model.values.ownColor, \.green) }
        }
    }

    /// Chooses a colour. `standard` is the one of the theme.
    private func color(_ chosen: Binding<RGB?>, _ standard: KeyPath<Theme.Palette, RGB>) -> some View {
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

    private var tabs: some View {
        Section {
            Toggle("Keep online channels first", isOn: $model.values.liveFirst)
        } header: {
            Text("Tabs")
        } footer: {
            Text("Needs an account. A tab moves to the end of the online ones when its channel goes online or offline.")
        }
    }

    private var messages: some View {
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
    }

    private var previews: some View {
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
        } header: {
            Text("Previews")
        } footer: {
            Text("With image previews, every link shown in the chat is checked for an image, so its site sees your IP address. Turn on “Tap to show previews” to prevent that. Clips need an account.")
        }
    }

    private var sending: some View {
        Section {
            Toggle("Play a sound when mentioned", isOn: $model.values.mentionSound)
            Toggle("Allow duplicate messages", isOn: $model.values.allowsDuplicates)
        } header: {
            Text("Chat")
        } footer: {
            Text("The sound is for channels that are open but not on the screen. Duplicates get past Twitch's check for repeated messages.")
        }
    }

    private var emotes: some View {
        Section {
            Toggle("Animate emotes", isOn: $model.values.animatesEmotes)
            Toggle("Enable proxy", isOn: $model.values.usesProxy)
            if model.values.usesProxy {
                TextField("Address", text: $proxy)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .keyboardType(.URL)
                    .submitLabel(.done)
                    .onSubmit(useProxy)
            }
        } header: {
            Text("Emotes")
        } footer: {
            if model.values.usesProxy, !isProxyAddress(address: proxy) {
                Text("Must be an http:// or https:// address with a host and no path.").foregroundStyle(.red)
            } else {
                Text("The proxy is for 7TV, BetterTTV and FrankerFaceZ.")
            }
        }
    }

    /// Not at every letter: a change connects anew.
    private func useProxy() {
        let address = proxy.trimmingCharacters(in: .whitespacesAndNewlines)
        if isProxyAddress(address: address) { model.values.proxy = address }
    }

    @ViewBuilder private var playerSection: some View {
        Section {
            Picker("Player", selection: $player) {
                Text("Twitch").tag(PlayerKind.twitch)
                Text("Native").tag(PlayerKind.native)
            }
            .pickerStyle(.inline)
            .labelsHidden()
        } header: {
            Text("Player")
        } footer: {
            Text("Twitch does not support the native player: it may stop working.")
        }
        if player == .twitch {
            Section {
                Toggle("Restyle Twitch's player", isOn: $stylesPlayer)
            } footer: {
                Text("Smaller texts, a large pause button in the middle, and no buttons to follow or subscribe over the video.")
            }
        }
        if player == .native {
            Section {
                Picker("Quality", selection: $quality) {
                    ForEach(qualities, id: \.self) { Text(verbatim: "\($0)p").tag($0) }
                }
            } footer: {
                Text("Choose a lower one if the stream stops often. If a channel does not have it, the next lower one is shown. 1440p is only for those signed in to the player.")
            }
        }
    }
}

private extension TimeStyle {
    /// A time that looks different in each style.
    var example: String? {
        let date = Calendar.current.date(bySettingHour: 9, minute: 5, second: 7, of: .now) ?? .now
        return text(UInt64(date.timeIntervalSince1970 * 1000))
    }
}
