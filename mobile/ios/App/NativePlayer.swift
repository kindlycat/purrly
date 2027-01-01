import AVKit
import Combine
import MediaPlayer
import SwiftUI

/// The stream of a channel in the player of the system, with controls of our
/// own. It is much closer to what is live than Twitch's player is on phones.
struct NativePlayer: View {
    let channel: String
    let fills: Bool
    /// The height of the video that the user chose, or `auto`.
    @Binding var quality: Int
    /// How high it is with `auto`, at most.
    let limit: Int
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
    /// The quality follows the connection.
    static let auto = 0
    /// Where its limits are kept, that for the cellular network apart.
    static let limitKey = "qualityLimit"
    static let cellularLimitKey = "cellularQualityLimit"
    /// More than any stream has.
    static let best = 10_000
    static let defaultLimit = best

    init(
        channel: String, fills: Bool, quality: Binding<Int>, limit: Int, muted: Binding<Bool>, paused: Binding<Bool>,
        fullScreen: Binding<Bool>, problem: Binding<StreamProblem?>, page: Binding<TwitchPage?>,
        makesClip: Bool, makeClip: @escaping () -> Void
    ) {
        (self.channel, self.fills, self.limit) = (channel, fills, limit)
        (self.makesClip, self.makeClip) = (makesClip, makeClip)
        (_quality, _muted, _paused) = (quality, muted, paused)
        (_fullScreen, _problem, _page) = (fullScreen, problem, page)
        _stream = StateObject(wrappedValue: StreamPlayer(
            quality: quality.wrappedValue, limit: limit, paused: paused.wrappedValue))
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
            .onChange(of: [quality, limit]) { stream.choose(quality, limit: limit) }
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
    /// Whether the stream could be closer to what is live, such as after a stop.
    @Published private var lags = false
    var isLive: Bool { !lags }
    /// The heights of the video that the channel has, the best first. Empty until
    /// they are known.
    @Published private(set) var qualities: [Int] = []
    /// The height of the video that is shown, chosen the way the core does.
    var shownQuality: Int {
        let limit = lowered ?? quality
        return qualities.first { $0 <= limit } ?? qualities.last ?? limit
    }
    var qualityName: String { isAuto && qualities.isEmpty ? "Auto" : "\(shownQuality)p" }
    /// Whether the quality follows the connection. One that the user chose stays.
    @Published private(set) var isAuto: Bool
    /// The height of the video, at most.
    @Published private var quality: Int
    /// The height that a slow connection has lowered it to, if it has.
    @Published private var lowered: Int?
    /// When the stream was waited for, a second at a time.
    private var waited: [Date] = []
    /// Since when it was not.
    private var steadySince = Date()
    /// How long it has to be steady before a better quality is tried.
    private var triesAfter = StreamPlayer.leastSteady
    private var triedAt = Date.distantPast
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
    private var channel: String?
    private var loading: Task<Void, Never>?
    /// Whether some of the stream of this channel was shown. Then it is loaded until
    /// it comes back.
    private var hasShown = false
    /// Lets the app go on for a while in the background, where nothing plays until
    /// the stream is back.
    private var awake = UIBackgroundTaskIdentifier.invalid
    private var watching: Task<Void, Never>?
    private var playlists: Playlists?
    private var observed: [NSKeyValueObservation] = []
    private var rates: AnyCancellable?

    private enum Place {
        case kept
        /// The picture stands still until the newest video is loaded (see `look`).
        case held
        case changing
    }
    private var place = Place.kept
    /// Whether it is held because the stream stopped.
    private var hasStopped = false
    private var placedAt = Date.distantPast
    /// Since when it is held because of a jump, and not because the stream stopped.
    private var jumpsSince = Date.distantPast
    /// Up to where the video was loaded at each look, while the picture is held.
    private var ends: [Double] = []
    /// For how many of these looks enough was loaded to go on.
    private var readyLooks = 0
    /// The least that was missing while the stream played (see `missing`): the part
    /// that is still being made, and what it takes to get here.
    private var leastMissing = Double.infinity
    /// For how many looks the stream has waited by itself.
    private var waitedLooks = 0
    private var wasAd = false
    /// How many seconds were loaded at each of the last looks.
    private var aheads: [Double] = []
    /// When the stream stopped lately.
    private var stops: [Date] = []
    private var isPaused: Bool { player.timeControlStatus == .paused && place == .kept }

    private var pausedAt: Date?
    /// Whether the user wants it paused, also when it is loaded again.
    @Published private(set) var staysPaused: Bool
    /// Whether to go on playing when the app is back.
    private var resumes = false
    /// Whether the app was in the background, not only behind something.
    private var wasAway = false

    init(quality: Int, limit: Int, paused: Bool) {
        isAuto = quality == NativePlayer.auto
        self.quality = quality == NativePlayer.auto ? limit : quality
        staysPaused = paused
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
        // The player only pauses then.
        center.addObserver(self, selector: #selector(ended), name: AVPlayerItem.failedToPlayToEndTimeNotification, object: nil)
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
        (qualities, playlists, hasShown) = ([], nil, false)
        (lowered, waited, triesAfter) = (nil, [], Self.leastSteady)
        load(channel)
    }

    /// `limit` is for `NativePlayer.auto`.
    func choose(_ quality: Int, limit: Int) {
        isAuto = quality == NativePlayer.auto
        self.quality = isAuto ? limit : quality
        triesAfter = Self.leastSteady
        change(to: nil)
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
        take(center.playCommand) { if $0.isPaused { $0.togglePlaying() } }
        take(center.pauseCommand) {
            // While the stream is loaded again, nothing plays that could be paused.
            if $0.isPaused { $0.staysPaused = true } else { $0.togglePlaying() }
        }
        take(center.togglePlayPauseCommand) { $0.togglePlaying() }
    }

    private func showOnLockScreen() {
        guard let channel, player.currentItem != nil else { return }
        var info: [String: Any] = [
            MPMediaItemPropertyTitle: title ?? channel,
            MPMediaItemPropertyArtist: channel,
            MPNowPlayingInfoPropertyIsLiveStream: true,
            MPNowPlayingInfoPropertyMediaType: MPNowPlayingInfoMediaType.video.rawValue,
            MPNowPlayingInfoPropertyPlaybackRate: isPaused ? 0.0 : 1.0,
        ]
        if let avatar {
            // It is asked for on any thread.
            info[MPMediaItemPropertyArtwork] = MPMediaItemArtwork(boundsSize: avatar.size) { @Sendable _ in avatar }
        }
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
    }

    func togglePlaying() {
        if isPaused {
            staysPaused = false
            if player.currentItem?.status == .unknown { hold() } else { resume() }
        } else {
            staysPaused = true
            player.pause()
            if place != .kept {
                // It was paused already, so the player does not tell.
                place = .kept
                statusChanged()
            }
        }
    }

    /// How many seconds the stream is behind what happens. Nothing in an ad.
    var secondsBehind: Double? {
        guard state != .loading, let playlists, let item = player.currentItem, let shown = item.currentDate(),
              item.currentTime().seconds >= playlists.liveFrom
        else { return nil }
        return playlists.delay(shown)
    }

    /// Goes to the newest video.
    func goLive() {
        guard let item = player.currentItem, item.status == .readyToPlay else { return }
        let isPlaying = player.timeControlStatus == .playing && pausedAt == nil
        (pausedAt, staysPaused) = (nil, false)
        // While it plays, the newest is loaded already.
        if isPlaying, spare(in: item) > 0.5 { return move(item) }
        hold()
        if place == .held { place = .changing }
        player.seek(to: .positiveInfinity) { [weak self] _ in
            Task { @MainActor in
                if let self, self.place == .changing, item === self.player.currentItem { self.place = .held }
            }
        }
    }

    /// Goes on after a pause, close to what is live.
    private func resume() {
        guard let item = player.currentItem, item.status == .readyToPlay, let since = pausedAt else {
            pausedAt = nil
            return player.play()
        }
        let pause = -since.timeIntervalSinceNow
        // An ad is to be shown in full. Where it ends, `look` goes to the newest video.
        let isAd = adLeft(in: item) > 0.5
        guard pause <= (isAd ? Self.longestPause : 2) else { return goLive() }
        pausedAt = nil
        // After a short pause, the newest is loaded already.
        if !isAd, spare(in: item) > 0.5 { move(item) } else { player.play() }
    }

    func close() {
        letSleep()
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

    /// Loads the stream, after `wait` seconds. What was shown already is tried until
    /// it comes back.
    private func load(_ channel: String, after wait: Double = 0) {
        if hasShown { stayAwake() }
        loading?.cancel()
        watching?.cancel()
        player.replaceCurrentItem(with: nil)
        (pausedAt, state) = (nil, .loading)
        (place, waitedLooks, wasAd) = (.kept, 0, false)
        (aheads, lags, leastMissing) = ([], false, .infinity)
        loading = Task {
            var wait = wait
            while true {
                if wait > 0 { try? await Task.sleep(for: .seconds(wait)) }
                if Task.isCancelled { return }
                do {
                    let address = try await client.streamAddress(
                        login: channel, webToken: PlayerAccount.shared.token())
                    guard !Task.isCancelled, let url = URL(string: address) else { return }
                    return play(url)
                } catch {
                    if Task.isCancelled { return }
                    if error as? StreamError == .Offline { return fail(.offline) }
                    guard hasShown else { return fail(.failed) }
                }
                wait = min(max(1, 2 * wait), Self.lastRetry)
            }
        }
    }

    /// The longest wait before the stream is loaded again, in seconds.
    private static let lastRetry = 10.0

    private func fail(_ problem: StreamProblem) {
        letSleep()
        report(problem)
    }

    private func stayAwake() {
        guard awake == .invalid else { return }
        awake = UIApplication.shared.beginBackgroundTask { [weak self] in
            MainActor.assumeIsolated { self?.letSleep() }
        }
    }

    private func letSleep() {
        guard awake != .invalid else { return }
        UIApplication.shared.endBackgroundTask(awake)
        awake = .invalid
    }

    private func play(_ url: URL) {
        let asset = AVURLAsset(url: url)
        let playlists = Playlists(quality: lowered ?? quality)
        self.playlists = playlists
        playlists.found = { [weak self, weak playlists] in
            if let self, playlists === self.playlists { self.qualities = $0 }
        }
        asset.resourceLoader.setDelegate(playlists, queue: .main)
        let item = AVPlayerItem(asset: asset)
        // Otherwise every stop puts it further behind.
        item.automaticallyPreservesTimeOffsetFromLive = true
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
                } else if playlists?.offline == true {
                    self.fail(.offline)
                } else if self.hasShown, let channel = self.channel {
                    self.load(channel, after: Self.lastRetry)
                } else {
                    self.fail(.failed)
                }
            }
        })
        watching = Task { [weak self] in await self?.watch(item) }
        // Heard also when the phone is set to silent.
        try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .moviePlayback)
        player.replaceCurrentItem(with: item)
        if !staysPaused { hold() }
    }

    /// Loads the stream again when it stops for long.
    private func watch(_ item: AVPlayerItem) async {
        var (last, loaded, stopped) = (item.currentTime(), 0.0, 0)
        while stopped < 8 {
            for _ in 0..<Self.looksPerSecond {
                do { try await Task.sleep(for: .seconds(1) / Self.looksPerSecond) } catch { return }
                look(item)
            }
            let now = item.currentTime()
            let waits = now == last && !isPaused
            let end = now.seconds + loadedAhead(of: item)
            // A quality that the user chose may load slowly, and would begin anew.
            stopped = waits && (isAuto || end <= loaded) ? stopped + 1 : 0
            (last, loaded) = (now, end)
            // A jump takes a moment on any connection.
            let jumps = place != .kept && -jumpsSince.timeIntervalSinceNow < Self.longestJump
            if waits { if !jumps { lowerIfSlow() } } else if player.timeControlStatus == .playing { raiseIfSteady() }
            if waits || isPaused { steadySince = Date() }
        }
        loadAgain()
    }

    private static let looksPerSecond = 10
    /// How long a jump may take, which is no sign of a slow connection.
    private static let longestJump: TimeInterval = 2.5
    /// In seconds.
    private static let longestCatchUp = 6

    /// Gets close to what is live only while the picture stands still anyway: before
    /// the stream begins, after a stop, and where an ad ends. After a pause, `resume`
    /// does it. The player itself would begin further behind, and stay there. At
    /// another time it would be a jump, and a higher speed makes the player stop.
    private func look(_ item: AVPlayerItem) {
        guard item === player.currentItem, item.status == .readyToPlay else { return }
        let untilLive = adLeft(in: item)
        // An ad is to be shown in full. The stream may take a while to follow it.
        let isAd = untilLive > 0.5
        let adEnded = wasAd && untilLive <= 0
        wasAd = untilLive > 0
        if place == .held {
            if isAd || hasNewest(item) { move(item, isAd: isAd) }
            return
        }
        guard place == .kept, -placedAt.timeIntervalSinceNow > 1.5 else {
            waitedLooks = 0
            return
        }
        if player.timeControlStatus == .waitingToPlayAtSpecifiedRate {
            waitedLooks += 1
            // The system may stop the app in the background when it does not play.
            guard waitedLooks > 4, !isAd, UIApplication.shared.applicationState != .background else { return }
            if untilLive <= 0, !adEnded { stops = stops.suffix(9) + [Date()] }
            hold(stopped: true)
        } else {
            waitedLooks = 0
            guard player.timeControlStatus == .playing, !isAd else { return }
            if adEnded, spare(in: item) > 0.5 { return move(item) }
            if untilLive <= 0 { leastMissing = min(leastMissing, missing(in: item)) }
            aheads = aheads.suffix(5 * Self.looksPerSecond - 1) + [loadedAhead(of: item)]
            guard aheads.count == 5 * Self.looksPerSecond, let least = aheads.min() else { return }
            let lags = least - needed > (lags ? 0.5 : 0.7)
            if lags != self.lags { self.lags = lags }
        }
    }

    /// How many seconds of an ad are left. None without one.
    private func adLeft(in item: AVPlayerItem) -> Double { (playlists?.liveFrom ?? 0) - item.currentTime().seconds }

    /// Lets the picture stand still until the newest video is loaded.
    private func hold(stopped: Bool = false) {
        guard UIApplication.shared.applicationState != .background else { return player.play() }
        (place, hasStopped, ends, readyLooks, waitedLooks, state) = (.held, stopped, [], 0, 0, .loading)
        (aheads, lags) = ([], false)
        jumpsSince = stopped ? .distantPast : Date()
        player.currentItem?.automaticallyPreservesTimeOffsetFromLive = true
        player.pause()
    }

    private func hasNewest(_ item: AVPlayerItem) -> Bool {
        let ahead = loadedAhead(of: item)
        ends.append(item.currentTime().seconds + ahead)
        // Twitch offers no more than two parts, mostly of two seconds, after the
        // place where the player begins.
        if !hasStopped, ahead >= 3.5 || ends.count >= 2 * Self.looksPerSecond && ahead >= 1 { return true }
        if hasStopped {
            if spare(in: item) >= 0 { readyLooks += 1 }
            // A slow connection may never load all that was missed.
            if readyLooks > Self.longestCatchUp * Self.looksPerSecond { return true }
            if missing(in: item) > leastMissing + 2 { return false }
        }
        // What is new loads only as fast as it is made.
        let looks = 6
        return ends.count > looks && ends[ends.count - 1] - ends[ends.count - 1 - looks] < 0.9 && spare(in: item) >= 0
    }

    /// How many seconds of the newest video are not loaded yet.
    private func missing(in item: AVPlayerItem) -> Double {
        guard let shown = item.currentDate(), let behind = playlists?.delay(shown) else { return .infinity }
        return behind - loadedAhead(of: item)
    }

    private func loadedAhead(of item: AVPlayerItem) -> Double {
        guard let end = item.loadedTimeRanges.last?.timeRangeValue.end else { return 0 }
        return (end - item.currentTime()).seconds
    }

    /// How many seconds should be loaded. More for a while after stops.
    private var needed: Double {
        min(2 + 0.5 * Double(stops.count { -$0.timeIntervalSinceNow <= Self.easesAfter }), 3.5)
    }
    private static let easesAfter: TimeInterval = 10 * 60

    /// How many more are.
    private func spare(in item: AVPlayerItem) -> Double { loadedAhead(of: item) - needed }

    /// Goes to the newest video that is loaded, and plays.
    private func move(_ item: AVPlayerItem, isAd: Bool = false) {
        (place, placedAt) = (.changing, Date())
        (aheads, lags) = ([], false)
        // It would go back to where it was behind before.
        item.automaticallyPreservesTimeOffsetFromLive = false
        let seconds = isAd ? 0 : spare(in: item)
        guard seconds > 0.3 else { return goOn(item) }
        let time = item.currentTime() + CMTime(seconds: seconds, preferredTimescale: 600)
        player.seek(to: time, toleranceBefore: .zero, toleranceAfter: .zero) { [weak self] _ in
            Task { @MainActor in self?.goOn(item) }
        }
    }

    private func goOn(_ item: AVPlayerItem) {
        // The user may have paused it meanwhile.
        guard place == .changing, item === player.currentItem else { return }
        place = .kept
        // It would wait for more to load otherwise.
        player.playImmediately(atRate: 1)
    }

    /// Tells also whether the channel is still live.
    private func loadAgain() {
        if let channel { load(channel) }
    }

    /// A connection that makes the stream wait this long within that time is too slow.
    private static let slowSeconds = 5
    private static let slowWithin: TimeInterval = 60
    /// While a better quality is tried.
    private static let slowSecondsTried = 3
    private static let leastSteady: TimeInterval = 3 * 60
    private static let mostSteady: TimeInterval = 30 * 60

    /// Notes a second of waiting. After many of them in a short time, takes the
    /// next lower quality, if there is one.
    private func lowerIfSlow() {
        guard isAuto else { return }
        let now = Date()
        waited = waited.filter { now.timeIntervalSince($0) <= Self.slowWithin } + [now]
        let isTried = now.timeIntervalSince(triedAt) <= Self.slowWithin
        guard waited.count >= (isTried ? Self.slowSecondsTried : Self.slowSeconds),
              let next = qualities.first(where: { $0 < shownQuality })
        else { return }
        if isTried { triesAfter = min(2 * triesAfter, Self.mostSteady) }
        change(to: next)
    }

    /// Tries the next better quality, up to the limit, after a while without
    /// waiting. When that fails, the next try is later.
    private func raiseIfSteady() {
        guard lowered != nil, -steadySince.timeIntervalSinceNow >= triesAfter else { return }
        let next = qualities.last { $0 > shownQuality && $0 <= quality }
        let isBest = next == qualities.first { $0 <= quality }
        change(to: isBest ? nil : next)
        triedAt = Date()
    }

    /// The stream goes on with the other quality in some seconds, without a stop.
    /// Loaded again, it could begin with an ad.
    private func change(to lowered: Int?) {
        (self.lowered, waited, triedAt, steadySince) = (lowered, [], .distantPast, Date())
        playlists?.setQuality(lowered ?? quality)
    }

    /// Twitch offers about the last half minute, of which the player is some
    /// seconds behind already. What was paused for longer may be gone.
    private static let longestPause: TimeInterval = 15

    private func statusChanged() {
        showOnLockScreen()
        let ready = player.currentItem?.status == .readyToPlay
        guard !isPaused else {
            // Not while another channel is loaded.
            if ready { (pausedAt, state) = (pausedAt ?? Date(), .paused) }
            return
        }
        // While it is held.
        guard player.timeControlStatus != .paused else { return }
        state = player.timeControlStatus == .playing ? .playing : .loading
        if state == .playing {
            hasShown = true
            letSleep()
        }
        // Not by our button, such as in the small window.
        if pausedAt != nil { resume() }
    }

    /// Notices the pauses in the small window, which the system makes itself.
    private func rateChanged(_ notification: Notification) {
        if player.rate != 0 {
            if staysPaused { staysPaused = false }
            return
        }
        // Not for a call, or when the stream failed or ended.
        let reason = notification.userInfo?[AVPlayer.rateDidChangeReasonKey] as? AVPlayer.RateDidChangeReason
        guard inPicture, place == .kept, reason == .setRateCalled, let item = player.currentItem, item.status == .readyToPlay,
              !item.duration.isNumeric || item.currentTime() < item.duration
        else { return }
        staysPaused = true
    }

    @objc private func leaving() { resumes = !isPaused }

    @objc private func left() {
        wasAway = true
        if place != .kept {
            place = .kept
            player.play()
        }
    }

    /// The system may have paused the stream meanwhile, such as for a call. The
    /// user may have, too, in the small window or on the lock screen.
    @objc private func cameBack() {
        if resumes, !inPicture, !staysPaused, place == .kept { player.play() }
        // The small window is not needed any more.
        if wasAway, inPicture { picture?.stopPictureInPicture() }
        (resumes, wasAway) = (false, false)
    }

    /// It is told on any thread.
    @objc nonisolated private func ended(_ notification: Notification) {
        let item = notification.object as? AVPlayerItem
        Task { @MainActor in if item === player.currentItem { loadAgain() } }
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
    /// Where the stream goes on after an ad, in seconds. Used on the main thread.
    private(set) var liveFrom = 0.0
    private let playlists: StreamPlaylists

    init(quality: Int) { playlists = client.streamPlaylists(height: UInt32(quality), tellsStart: false) }

    /// How many seconds the stream is behind, while that is shown which was recorded
    /// at `shown`.
    func delay(_ shown: Date) -> Double? { playlists.delay(shown: UInt64(max(0, shown.timeIntervalSince1970 * 1000))) }

    func setQuality(_ quality: Int) { playlists.setHeight(height: UInt32(quality)) }

    func resourceLoader(
        _ loader: AVAssetResourceLoader, shouldWaitForLoadingOfRequestedResource request: AVAssetResourceLoadingRequest
    ) -> Bool {
        guard let address = request.request.url?.absoluteString else { return false }
        Task { @MainActor in
            do {
                let playlist = try await playlists.load(address: address)
                if request.isCancelled { return }
                if !playlist.qualities.isEmpty { found(playlist.qualities.map(Int.init)) }
                liveFrom = playlist.liveFrom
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
