import SwiftUI

struct SettingsView: View {
    @AppStorage(PlayerKind.key) private var player = PlayerKind.twitch
    @AppStorage(NativePlayer.qualityKey) private var quality = NativePlayer.defaultQuality
    @Environment(\.dismiss) private var dismiss

    /// Some channels have others, which can be chosen in the player.
    private var qualities: [Int] {
        Set(NativePlayer.qualities + [quality]).sorted(by: >)
    }

    var body: some View {
        NavigationStack {
            Form {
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
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
            }
        }
    }
}
