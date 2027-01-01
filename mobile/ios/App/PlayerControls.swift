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
    /// A choice may get lost when they fade behind the menu.
    @State private var choosesQuality = false
    @AppStorage(showsDelayKey) private var showsDelay = true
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
        .task(id: Fading(shown: shown, uses: uses, state: stream.state, stays: voiceOver || wholeTitle || choosesQuality)) {
            if voiceOver { shown = true }
            guard shown, !voiceOver, !wholeTitle, !choosesQuality, stream.state == .playing else { return }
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
                Spacer(minLength: 0)
                if showsDelay { delay.layoutPriority(1) }
                button(muted ? "speaker.slash.fill" : "speaker.wave.2.fill", muted ? "Unmute" : "Mute") {
                    muted.toggle()
                }
                QualityButton(stream: stream, isOpen: $choosesQuality) { quality = $0 }
                    .disabled(stream.qualities.isEmpty)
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

    /// How many seconds the stream is behind what happens.
    private var delay: some View {
        TimelineView(.animation(minimumInterval: 1, paused: !shown)) { _ in
            if let seconds = stream.secondsBehind {
                ViewThatFits(in: .horizontal) {
                    delay(seconds, digits: seconds < 10 ? 1 : 0)
                    // Small phones have no room for more.
                    delay(seconds, digits: 0)
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Delay")
                .accessibilityValue("\(Int(seconds.rounded())) seconds")
            }
        }
    }

    private func delay(_ seconds: Double, digits: Int) -> some View {
        HStack(spacing: 4) {
            Image(systemName: "gauge.with.needle").font(.footnote.weight(.semibold))
            Text(verbatim: "\(seconds.formatted(.number.precision(.fractionLength(digits))))s").monospacedDigit()
        }
        .font(.subheadline.weight(.semibold))
        .fixedSize()
        .padding(.horizontal, 4)
    }

    /// Jumps to the newest video. The dot is red while that is shown.
    private var live: some View {
        Button {
            uses += 1
            stream.goLive()
        } label: {
            HStack(spacing: 6) {
                Circle().fill(stream.isLive ? .red : .gray).frame(width: 8, height: 8)
                Text("Live").font(.subheadline.weight(.semibold)).fixedSize()
            }
            .padding(.horizontal, 8)
            .frame(minHeight: 44)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(stream.isLive ? "Live" : "Go to live")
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

/// Shows the quality, and a menu to choose another. That of SwiftUI does not tell
/// when it is closed.
private struct QualityButton: UIViewRepresentable {
    @ObservedObject var stream: StreamPlayer
    @Binding var isOpen: Bool
    let choose: (Int) -> Void

    final class Button: UIButton {
        var opened: (Bool) -> Void = { _ in }

        override func contextMenuInteraction(
            _ interaction: UIContextMenuInteraction, willDisplayMenuFor configuration: UIContextMenuConfiguration,
            animator: UIContextMenuInteractionAnimating?
        ) {
            super.contextMenuInteraction(interaction, willDisplayMenuFor: configuration, animator: animator)
            opened(true)
        }

        override func contextMenuInteraction(
            _ interaction: UIContextMenuInteraction, willEndFor configuration: UIContextMenuConfiguration,
            animator: UIContextMenuInteractionAnimating?
        ) {
            super.contextMenuInteraction(interaction, willEndFor: configuration, animator: animator)
            opened(false)
        }
    }

    func makeUIView(context: Context) -> Button {
        let button = Button(type: .system)
        button.tintColor = .white
        let size = UIFont.preferredFont(forTextStyle: .subheadline).pointSize
        button.titleLabel?.font = .systemFont(ofSize: size, weight: .semibold)
        button.showsMenuAsPrimaryAction = true
        button.preferredMenuElementOrder = .fixed
        button.accessibilityLabel = String(localized: "Quality")
        return button
    }

    func updateUIView(_ button: Button, context: Context) {
        button.opened = { isOpen = $0 }
        button.isEnabled = context.environment.isEnabled
        if button.title(for: .normal) != stream.qualityName { button.setTitle(stream.qualityName, for: .normal) }
        button.accessibilityValue = stream.qualityName
        // Made when it is opened, so that nothing changes in an open one.
        button.menu = button.menu ?? UIMenu(children: [UIDeferredMenuElement.uncached { [stream, choose] in $0(Self.items(stream, choose)) }])
    }

    private static func items(_ stream: StreamPlayer, _ choose: @escaping (Int) -> Void) -> [UIAction] {
        let chosen = stream.isAuto ? NativePlayer.auto : stream.shownQuality
        let auto = stream.isAuto ? "Auto (\(stream.shownQuality)p)" : "Auto"
        return ([NativePlayer.auto] + stream.qualities).map { quality in
            UIAction(title: quality == NativePlayer.auto ? auto : "\(quality)p", state: quality == chosen ? .on : .off) { _ in
                choose(quality)
            }
        }
    }

    func sizeThatFits(_ size: ProposedViewSize, uiView: Button, context: Context) -> CGSize? {
        CGSize(width: max(52, uiView.intrinsicContentSize.width), height: 44)
    }
}
