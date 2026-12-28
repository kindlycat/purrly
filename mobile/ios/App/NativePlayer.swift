import AVKit
import Combine
import MediaPlayer
import SwiftUI

/// The stream of a channel in the player of the system, with controls of our
/// own. It is much closer to what is live than Twitch's player is on phones.
struct NativePlayer: View {
    let channel: String
    let fills: Bool
    /// The height of the video, at most. A new view is needed for another.
    @Binding var quality: Int
    @Binding var muted: Bool
    /// Whether the user paused the stream, for the view that comes after this one.
    @Binding var paused: Bool
    @Binding var fullScreen: Bool
    @Binding var problem: StreamProblem?
    @Binding var page: TwitchPage?
    let makesClip: Bool
    let makeClip: () -> Void
    @StateObject private var stream: StreamPlayer
    @State private var info: StreamInfo?

    /// Where the choice of the quality is kept.
    static let qualityKey = "quality"
    /// Enough for the width of an upright phone.
    static let defaultQuality = 720

    init(
        channel: String, fills: Bool, quality: Binding<Int>, muted: Binding<Bool>, paused: Binding<Bool>,
        fullScreen: Binding<Bool>, problem: Binding<StreamProblem?>, page: Binding<TwitchPage?>,
        makesClip: Bool, makeClip: @escaping () -> Void
    ) {
        (self.channel, self.fills) = (channel, fills)
        (self.makesClip, self.makeClip) = (makesClip, makeClip)
        (_quality, _muted, _paused) = (quality, muted, paused)
        (_fullScreen, _problem, _page) = (fullScreen, problem, page)
        _stream = StateObject(wrappedValue: StreamPlayer(quality: quality.wrappedValue, paused: paused.wrappedValue))
    }

    var body: some View {
        Video(stream: stream, fills: fills)
            .ignoresSafeArea(edges: fullScreen ? .all : [])
            .overlay {
                PlayerControls(
                    stream: stream, channel: channel, info: info, quality: $quality, muted: $muted,
                    fullScreen: $fullScreen, page: $page, makesClip: makesClip, makeClip: makeClip)
            }
            .onChange(of: muted, initial: true) { stream.player.isMuted = muted }
            .onChange(of: stream.staysPaused) { paused = stream.staysPaused }
            .onChange(of: channel, initial: true) {
                stream.report = { problem = $0 }
                stream.show(channel)
            }
            .onChange(of: info?.title, initial: true) { stream.title = info?.title }
            .task(id: info?.avatar) {
                stream.avatar = nil
                guard let avatar = info?.avatar, let url = URL(string: avatar),
                      let (data, _) = try? await URLSession.shared.data(from: url),
                      let image = UIImage(data: data), !Task.isCancelled
                else { return }
                stream.avatar = image
            }
            .task(id: channel) {
                info = nil
                while !Task.isCancelled {
                    // What is known stays when it cannot be loaded.
                    if let new = try? await client.streamInfo(login: channel), !Task.isCancelled { info = new }
                    try? await Task.sleep(for: .seconds(60))
                }
            }
    }
}

private struct Video: UIViewRepresentable {
    let stream: StreamPlayer
    let fills: Bool

    final class Layer: UIView {
        override static var layerClass: AnyClass { AVPlayerLayer.self }
    }

    func makeCoordinator() -> StreamPlayer { stream }

    func makeUIView(context: Context) -> Layer {
        let view = Layer()
        view.backgroundColor = .black
        if let layer = view.layer as? AVPlayerLayer {
            layer.player = stream.player
            stream.allowPictureInPicture(of: layer)
        }
        return view
    }

    func updateUIView(_ view: Layer, context: Context) {}

    static func dismantleUIView(_ view: Layer, coordinator: StreamPlayer) { coordinator.close() }

    func sizeThatFits(_ size: ProposedViewSize, uiView: Layer, context: Context) -> CGSize? {
        streamSize(size, fills: fills)
    }
}

/// Plays the stream of a channel, and keeps it going.
@MainActor
final class StreamPlayer: NSObject, ObservableObject {
    enum State {
        case loading, playing, paused
    }

    @Published private(set) var state = State.loading
    /// How many seconds the user's pauses have put the stream behind.
    @Published private(set) var delay: TimeInterval = 0
    var behind: Bool { delay > 0 }
    /// The heights of the video that the channel has, the best first. Empty until
    /// they are known.
    @Published private(set) var qualities: [Int] = []
    /// The height of the video that is shown, chosen the way the core does.
    var shownQuality: Int { qualities.first { $0 <= quality } ?? qualities.last ?? quality }
    let player = AVPlayer()
    /// Whether the video is in a small window over other apps.
    @Published private(set) var inPicture = false
    static let hasPictureInPicture = AVPictureInPictureController.isPictureInPictureSupported()
    private var picture: AVPictureInPictureController?
    /// For the lock screen.
    var title: String? { didSet { if title != oldValue { showOnLockScreen() } } }
    var avatar: UIImage? { didSet { if avatar !== oldValue { showOnLockScreen() } } }
    private var commands: [(command: MPRemoteCommand, target: Any)] = []
    var report: (StreamProblem?) -> Void = { _ in }
    private let quality: Int
    private var channel: String?
    private var loading: Task<Void, Never>?
    private var watching: Task<Void, Never>?
    private var playlists: Playlists?
    private var observed: [NSKeyValueObservation] = []
    private var rates: AnyCancellable?
    private var pausedAt: Date?
    private var pausedByUser = false
    /// Whether the user wants it paused, also when it is loaded again.
    @Published private(set) var staysPaused: Bool
    /// Whether to go on playing when the app is back.
    private var resumes = false
    /// Whether the app was in the background, not only behind something.
    private var wasAway = false

    init(quality: Int, paused: Bool) {
        (self.quality, staysPaused) = (quality, paused)
        super.init()
        // A TV could not load our playlists. It can show the screen of the phone.
        player.allowsExternalPlayback = false
        // It can still be heard while the phone is locked.
        player.audiovisualBackgroundPlaybackPolicy = .continuesIfPossible
        takeCommands()
        let center = NotificationCenter.default
        center.addObserver(self, selector: #selector(leaving), name: UIApplication.willResignActiveNotification, object: nil)
        center.addObserver(self, selector: #selector(left), name: UIApplication.didEnterBackgroundNotification, object: nil)
        center.addObserver(self, selector: #selector(cameBack), name: UIApplication.didBecomeActiveNotification, object: nil)
        center.addObserver(self, selector: #selector(ended), name: AVPlayerItem.didPlayToEndTimeNotification, object: nil)
        // It is told on any thread.
        rates = center.publisher(for: AVPlayer.rateDidChangeNotification, object: player)
            .receive(on: DispatchQueue.main)
            .sink { [weak self] notification in MainActor.assumeIsolated { self?.rateChanged(notification) } }
        observed = [player.observe(\.timeControlStatus) { [weak self] _, _ in
            Task { @MainActor in self?.statusChanged() }
        }]
    }

    func show(_ channel: String) {
        guard channel != self.channel else { return }
        // Not for the first one: the player before may have been paused.
        if self.channel != nil { staysPaused = false }
        self.channel = channel
        (qualities, playlists) = ([], nil)
        load(channel)
    }

    func allowPictureInPicture(of layer: AVPlayerLayer) {
        guard Self.hasPictureInPicture, let picture = AVPictureInPictureController(playerLayer: layer) else { return }
        // Also when the user leaves the app.
        picture.canStartPictureInPictureAutomaticallyFromInline = true
        // There is nothing to skip to.
        picture.requiresLinearPlayback = true
        picture.delegate = self
        self.picture = picture
    }

    func togglePicture() {
        if inPicture { picture?.stopPictureInPicture() } else { picture?.startPictureInPicture() }
    }

    /// The buttons of the lock screen and of headphones.
    private func takeCommands() {
        func take(_ command: MPRemoteCommand, _ run: @escaping @MainActor (StreamPlayer) -> Void) {
            let target = command.addTarget { [weak self] _ in
                Task { @MainActor in if let self { run(self) } }
                return .success
            }
            commands.append((command, target))
        }
        let center = MPRemoteCommandCenter.shared()
        take(center.playCommand) { if $0.player.timeControlStatus == .paused { $0.togglePlaying() } }
        take(center.pauseCommand) { if $0.player.timeControlStatus != .paused { $0.togglePlaying() } }
        take(center.togglePlayPauseCommand) { $0.togglePlaying() }
    }

    private func showOnLockScreen() {
        guard let channel, player.currentItem != nil else { return }
        var info: [String: Any] = [
            MPMediaItemPropertyTitle: title ?? channel,
            MPMediaItemPropertyArtist: channel,
            MPNowPlayingInfoPropertyIsLiveStream: true,
            MPNowPlayingInfoPropertyMediaType: MPNowPlayingInfoMediaType.video.rawValue,
            MPNowPlayingInfoPropertyPlaybackRate: player.timeControlStatus == .paused ? 0.0 : 1.0,
        ]
        if let avatar {
            // It is asked for on any thread.
            info[MPMediaItemPropertyArtwork] = MPMediaItemArtwork(boundsSize: avatar.size) { @Sendable _ in avatar }
        }
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
    }

    func togglePlaying() {
        if player.timeControlStatus == .paused {
            staysPaused = false
            player.play()
        } else {
            (pausedByUser, staysPaused) = (true, true)
            player.pause()
        }
    }

    /// Goes to the newest video.
    func goLive() {
        guard player.currentItem?.status == .readyToPlay else { return }
        (delay, pausedAt, pausedByUser) = (0, nil, false)
        staysPaused = false
        player.seek(to: .positiveInfinity)
        player.play()
    }

    func close() {
        loading?.cancel()
        watching?.cancel()
        NotificationCenter.default.removeObserver(self)
        observed = []
        rates = nil
        picture?.stopPictureInPicture()
        picture = nil
        for (command, target) in commands { command.removeTarget(target) }
        commands = []
        MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
        player.replaceCurrentItem(with: nil)
        // Lets the music of another app go on.
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    private func load(_ channel: String) {
        loading?.cancel()
        watching?.cancel()
        player.replaceCurrentItem(with: nil)
        (pausedAt, pausedByUser, delay, state) = (nil, false, 0, .loading)
        loading = Task {
            do {
                let address = try await client.streamAddress(
                    login: channel, webToken: PlayerAccount.shared.token())
                guard !Task.isCancelled, let url = URL(string: address) else { return }
                play(url)
            } catch {
                if !Task.isCancelled { report(error as? StreamError == .Offline ? .offline : .failed) }
            }
        }
    }

    private func play(_ url: URL) {
        let asset = AVURLAsset(url: url)
        let playlists = Playlists(quality: quality)
        self.playlists = playlists
        playlists.found = { [weak self, weak playlists] in
            if let self, playlists === self.playlists { self.qualities = $0 }
        }
        asset.resourceLoader.setDelegate(playlists, queue: .main)
        let item = AVPlayerItem(asset: asset)
        observed.removeSubrange(1...)
        observed.append(item.observe(\.status) { [weak self, weak playlists] item, _ in
            guard item.status != .unknown else { return }
            Task { @MainActor in
                guard let self, item === self.player.currentItem else { return }
                if item.status == .readyToPlay {
                    // The player does not tell, as it was not started.
                    if self.staysPaused { self.statusChanged() }
                    return
                }
                if item.currentTime().seconds > 0 {
                    self.loadAgain()
                } else {
                    self.report(playlists?.offline == true ? .offline : .failed)
                }
            }
        })
        watching = Task { [weak self] in await self?.watch(item) }
        // Heard also when the phone is set to silent.
        try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .moviePlayback)
        player.replaceCurrentItem(with: item)
        if !staysPaused { player.play() }
    }

    /// Loads the stream again when it stops for long.
    private func watch(_ item: AVPlayerItem) async {
        var (last, stopped) = (item.currentTime(), 0)
        while stopped < 8 {
            do { try await Task.sleep(for: .seconds(1)) } catch { return }
            let now = item.currentTime()
            stopped = now == last && player.timeControlStatus != .paused ? stopped + 1 : 0
            last = now
        }
        loadAgain()
    }

    /// Tells also whether the channel is still live.
    private func loadAgain() {
        if let channel { load(channel) }
    }

    /// Twitch offers about the last half minute, of which the player is some
    /// seconds behind already.
    private static let longestDelay: TimeInterval = 15

    private func statusChanged() {
        showOnLockScreen()
        let ready = player.currentItem?.status == .readyToPlay
        guard player.timeControlStatus != .paused else {
            // Not while another channel is loaded.
            if ready { (pausedAt, state) = (pausedAt ?? Date(), .paused) }
            return
        }
        state = player.timeControlStatus == .playing ? .playing : .loading
        guard let since = pausedAt else { return }
        let (pause, byUser) = (Date().timeIntervalSince(since), pausedByUser)
        (pausedAt, pausedByUser) = (nil, false)
        guard ready else { return }
        if byUser, delay + pause < Self.longestDelay {
            delay += pause
        } else if byUser || pause > 2 {
            goLive()
        }
    }

    /// Notices the pauses in the small window, which the system makes itself.
    private func rateChanged(_ notification: Notification) {
        if player.rate != 0 {
            if staysPaused { staysPaused = false }
            return
        }
        // Not for a call, or when the stream failed or ended.
        let reason = notification.userInfo?[AVPlayer.rateDidChangeReasonKey] as? AVPlayer.RateDidChangeReason
        guard inPicture, reason == .setRateCalled, let item = player.currentItem, item.status == .readyToPlay,
              !item.duration.isNumeric || item.currentTime() < item.duration
        else { return }
        staysPaused = true
    }

    @objc private func leaving() { resumes = player.timeControlStatus != .paused }

    @objc private func left() { wasAway = true }

    /// The system may have paused the stream meanwhile, such as for a call. The
    /// user may have, too, in the small window or on the lock screen.
    @objc private func cameBack() {
        if resumes, !inPicture, !staysPaused { player.play() }
        // The small window is not needed any more.
        if wasAway, inPicture { picture?.stopPictureInPicture() }
        (resumes, wasAway) = (false, false)
    }

    @objc private func ended(_ notification: Notification) {
        if notification.object as? AVPlayerItem === player.currentItem { loadAgain() }
    }
}

extension StreamPlayer: AVPictureInPictureControllerDelegate {
    nonisolated func pictureInPictureControllerDidStartPictureInPicture(_ controller: AVPictureInPictureController) {
        Task { @MainActor in inPicture = true }
    }

    nonisolated func pictureInPictureControllerDidStopPictureInPicture(_ controller: AVPictureInPictureController) {
        Task { @MainActor in inPicture = false }
    }

    nonisolated func pictureInPictureController(
        _ controller: AVPictureInPictureController,
        restoreUserInterfaceForPictureInPictureStopWithCompletionHandler done: @escaping (Bool) -> Void
    ) {
        // The place of the video is still there.
        done(true)
    }
}

/// Gives the player the playlists from the core. The player loads the video
/// itself.
private final class Playlists: NSObject, AVAssetResourceLoaderDelegate, @unchecked Sendable {
    /// Whether the channel turned out not to be live. Used on the main thread.
    private(set) var offline = false
    /// Told the qualities of the channel. Used on the main thread.
    var found: ([Int]) -> Void = { _ in }
    private let quality: Int

    init(quality: Int) { self.quality = quality }

    func resourceLoader(
        _ loader: AVAssetResourceLoader, shouldWaitForLoadingOfRequestedResource request: AVAssetResourceLoadingRequest
    ) -> Bool {
        guard let address = request.request.url?.absoluteString else { return false }
        Task { @MainActor in
            do {
                let playlist = try await client.streamPlaylist(address: address, height: UInt32(quality))
                if request.isCancelled { return }
                if !playlist.qualities.isEmpty { found(playlist.qualities.map(Int.init)) }
                request.contentInformationRequest?.contentType = "public.m3u-playlist"
                request.dataRequest?.respond(with: Data(playlist.text.utf8))
                request.finishLoading()
            } catch {
                if error as? StreamError == .Offline { offline = true }
                if !request.isCancelled { request.finishLoading(with: error) }
            }
        }
        return true
    }
}
