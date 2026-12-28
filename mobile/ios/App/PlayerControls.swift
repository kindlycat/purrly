import SwiftUI

/// The buttons over the video of `NativePlayer`. They fade while it plays, and
/// a tap brings them back.
struct PlayerControls: View {
    @ObservedObject var stream: StreamPlayer
    let channel: String
    let info: StreamInfo?
    @Binding var quality: Int
    @Binding var muted: Bool
    @Binding var fullScreen: Bool
    @Binding var page: TwitchPage?
    /// Whether a clip is being made.
    let makesClip: Bool
    let makeClip: () -> Void
    @State private var shown = true
    /// Counts what is done with the buttons, which keeps them for longer.
    @State private var uses = 0
    @State private var wholeTitle = false
    @State private var copied = false
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOver

    private struct Fading: Equatable {
        let shown: Bool, uses: Int, state: StreamPlayer.State, stays: Bool
    }

    var body: some View {
        ZStack {
            Color.black.opacity(shown ? 0.4 : 0)
                .ignoresSafeArea(edges: fullScreen ? .all : [])
                .contentShape(.rect)
                .onTapGesture {
                    wholeTitle = false
                    withAnimation(.easeOut(duration: 0.2)) { shown.toggle() }
                }
                .accessibilityHidden(true)
            // Only made invisible, so that an open menu stays.
            buttons
                .opacity(shown ? 1 : 0)
                .allowsHitTesting(shown)
            if stream.state == .loading {
                ProgressView().controlSize(.large).tint(.white).allowsHitTesting(false)
            }
        }
        .foregroundStyle(.white)
        .task(id: Fading(shown: shown, uses: uses, state: stream.state, stays: voiceOver || wholeTitle)) {
            if voiceOver { shown = true }
            guard shown, !voiceOver, !wholeTitle, stream.state == .playing else { return }
            do { try await Task.sleep(for: .seconds(3)) } catch { return }
            withAnimation(.easeOut(duration: 0.3)) { shown = false }
        }
    }

    private var buttons: some View {
        ZStack {
            // A long title needs its room.
            if stream.state != .loading, !wholeTitle {
                let playing = stream.state == .playing
                button(playing ? "pause.fill" : "play.fill", playing ? "Pause" : "Play", size: 34) {
                    stream.togglePlaying()
                }
            }
            top
            HStack(spacing: 0) {
                live
                if let info { viewers(Int(info.viewers)) }
                Spacer()
                button(muted ? "speaker.slash.fill" : "speaker.wave.2.fill", muted ? "Unmute" : "Mute") {
                    muted.toggle()
                }
                Menu {
                    let shown = Binding { stream.shownQuality } set: { quality = $0 }
                    Picker("Quality", selection: shown) {
                        ForEach(stream.qualities, id: \.self) { Text(verbatim: "\($0)p").tag($0) }
                    }
                } label: {
                    Text(verbatim: "\(stream.shownQuality)p")
                        .font(.subheadline.weight(.semibold))
                        .frame(minWidth: 52, minHeight: 44)
                        .contentShape(.rect)
                }
                .disabled(stream.qualities.isEmpty)
                .accessibilityLabel("Quality")
                .accessibilityValue(Text(verbatim: "\(stream.shownQuality)p"))
                if StreamPlayer.hasPictureInPicture {
                    button(
                        stream.inPicture ? "pip.exit" : "pip.enter",
                        stream.inPicture ? "Leave picture in picture" : "Picture in picture"
                    ) { stream.togglePicture() }
                }
                button(
                    fullScreen ? "arrow.down.right.and.arrow.up.left" : "arrow.up.left.and.arrow.down.right",
                    fullScreen ? "Leave full screen" : "Full screen"
                ) { fullScreen.toggle() }
            }
            .padding(.horizontal, 4)
            .frame(maxHeight: .infinity, alignment: .bottom)
        }
    }

    /// The streamer and the title. A tap shows all of it, with a button to copy
    /// it.
    private var top: some View {
        let title = info?.title ?? ""
        return HStack(alignment: .top, spacing: 0) {
            Button {
                uses += 1
                if !title.isEmpty { wholeTitle.toggle() }
            } label: {
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: info?.name ?? channel).font(.subheadline.weight(.semibold)).lineLimit(1)
                    if !title.isEmpty {
                        Text(verbatim: title)
                            .font(.footnote)
                            .multilineTextAlignment(.leading)
                            .lineLimit(wholeTitle ? nil : 1)
                            .opacity(0.85)
                    }
                }
                .padding(12)
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            if wholeTitle {
                button(copied ? "checkmark" : "doc.on.doc", copied ? "Copied" : "Copy the title") {
                    UIPasteboard.general.string = title
                    copied = true
                }
            } else {
                button("scissors", "Make a clip", run: makeClip)
                    .opacity(makesClip ? 0 : 1)
                    .overlay { if makesClip { ProgressView().tint(.white) } }
                button("heart", "Follow") { page = .channel(channel) }
                button("gift", "Subscribe or give a sub") { page = .subscribe(channel) }
            }
        }
        .padding(.trailing, 4)
        .frame(maxHeight: .infinity, alignment: .top)
        .onChange(of: title) { (wholeTitle, copied) = (false, false) }
        .onChange(of: wholeTitle) { copied = false }
    }

    private func viewers(_ count: Int) -> some View {
        HStack(spacing: 4) {
            Image(systemName: "person.fill").font(.caption)
            Text(count, format: .number.notation(.compactName)).monospacedDigit()
        }
        .font(.subheadline.weight(.semibold))
        .fixedSize()
        .padding(.horizontal, 8)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Viewers")
        .accessibilityValue(Text(count, format: .number))
    }

    /// Jumps to the newest video. The dot is red while nothing was missed.
    private var live: some View {
        Button {
            uses += 1
            stream.goLive()
        } label: {
            HStack(spacing: 6) {
                Circle().fill(stream.behind ? .gray : .red).frame(width: 8, height: 8)
                Text("Live").font(.subheadline.weight(.semibold))
            }
            .padding(.horizontal, 8)
            .frame(minHeight: 44)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(stream.behind ? "Go to live" : "Live")
    }

    private func button(
        _ symbol: String, _ label: LocalizedStringKey, size: CGFloat = 17, run: @escaping () -> Void
    ) -> some View {
        Button {
            uses += 1
            run()
        } label: {
            Image(systemName: symbol)
                .font(.system(size: size, weight: .semibold))
                .frame(width: max(44, size * 2), height: max(44, size * 2))
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
    }
}
